// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! An agent's wait is a row of its own transcript. The kernel writes the row when the wait
//! starts and rewrites that same row when the agent wakes, with what woke it and how long it
//! waited, so every client shows the wait from the transcript instead of deriving it.
use super::*;
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, ExecutionState, InboxEvent};
use crate::history::SessionHistoryEntry;
use crate::terminal::{TerminalOutputAppend, TerminalOutputKind};

const WAIT_TOOL: &str = "chariox.wait";
const WAIT_ROW_KEY_PREFIX: &str = "wait:";

/// Whether `entry` is the kernel's row of a wait. It runs as long as the wait does, but it is no
/// command of the provider, and it is filed in the turn that is active when it is written: the
/// agent's next one, if that has started by then.
pub fn is_wait_row(entry: &SessionHistoryEntry) -> bool {
    entry
        .merge_key
        .as_deref()
        .is_some_and(|key| key.starts_with(WAIT_ROW_KEY_PREFIX))
}

/// Writing a row and closing it are one decision about the wait at a time: a wake that lands while
/// the row is being written finds the row, or the writer finds the wake.
static WAIT_ROWS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn wait_rows_guard() -> std::sync::MutexGuard<'static, ()> {
    WAIT_ROWS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn wait_merge_key(task_id: &str, started_at_ms: u64) -> String {
    format!("{WAIT_ROW_KEY_PREFIX}{task_id}:{started_at_ms}")
}

impl KernelRuntimeOwnedState {
    /// The task's committed wait, as a running row. The settlement that committed the wait is a
    /// snapshot, so the row is written only for a wait that is still going on: a wake that landed
    /// since has moved the task on, or ended the wait through an event that names no task.
    pub fn record_wait_started(&self, task: &AgentTaskExecution) {
        let Some(wait) = task.wait.as_ref() else {
            self.record_detached_timer_wait_started(task);
            return;
        };
        let _rows = wait_rows_guard();
        let still_waiting = self
            .durable_state_store
            .agent_task(&task.task_id)
            .ok()
            .flatten()
            .is_some_and(|current| {
                current.state == ExecutionState::Waiting
                    && current.wait.as_ref().map(|w| w.started_at_ms) == Some(wait.started_at_ms)
            });
        if !still_waiting {
            return;
        }
        let ended_by = self
            .durable_state_store
            .agent_work_inbox(&task.room_id, &task.agent_id, wait.inbox_cursor, None)
            .unwrap_or_default()
            .into_iter()
            .find(|event| {
                event.attempted_at_ms.is_some()
                    && event.state != "pending"
                    && self.event_reports_wait_source(task, event)
            });
        let key = wait_merge_key(&task.task_id, wait.started_at_ms);
        self.write_task_wait_row(
            task,
            &key,
            serde_json::json!({
                "tool": WAIT_TOOL, "id": key, "work_id": task.task_id, "status": "running", "background": true,
                "input": {"reason": task.reason, "deadline_ms": wait.deadline_ms},
                "started_at_ms": wait.started_at_ms, "finished_at_ms": null,
            }),
        );
        if let Some(event) = ended_by {
            let (kind, label) = self.wait_woken_by_for_event(task, &event);
            self.close_wait_row(task, &key, kind, &event.source_id, label.as_deref());
        }
    }

    fn record_detached_timer_wait_started(&self, task: &AgentTaskExecution) {
        if task.state != ExecutionState::Done || !task.obligations.iter().any(|o| o.kind == "timer")
        {
            return;
        }
        let _rows = wait_rows_guard();
        let Some(current) = self
            .durable_state_store
            .agent_task(&task.task_id)
            .ok()
            .flatten()
            .filter(|current| current.state == ExecutionState::Done && current.wait.is_none())
        else {
            return;
        };
        let live_timers = self.live_detached_timers(&current);
        if let Some(earliest) = live_timers.iter().min_by_key(|wake| wake.created_at_ms) {
            let started_at_ms = earliest.created_at_ms;
            let key = wait_merge_key(&current.task_id, started_at_ms);
            if self.latest_wait_row(&current, &key).is_some() {
                return;
            }
            let deadline_ms = live_timers.iter().filter_map(|wake| wake.next_due_ms).min();
            self.write_task_wait_row(
                &current,
                &key,
                serde_json::json!({
                    "tool": WAIT_TOOL, "id": key, "work_id": current.task_id, "status": "running", "background": true,
                    "input": {"reason": earliest.label, "deadline_ms": deadline_ms},
                    "started_at_ms": started_at_ms, "finished_at_ms": null,
                }),
            );
            let ended_by = self
                .durable_state_store
                .agent_inbox_recent(&current.room_id, &current.agent_id, 64)
                .unwrap_or_default()
                .into_iter()
                .find(|event| {
                    event.attempted_at_ms.is_some()
                        && event.state != "pending"
                        && !event.is_retired_fire()
                        && event.is_timer_event()
                        && live_timers.iter().any(|wake| wake.id == event.source_id)
                });
            if let Some(event) = ended_by {
                self.close_wait_row(&current, &key, &event.kind, &event.source_id, None);
            }
            return;
        }
        // Race guard: a detached timer fired right after the turn settled Done and before this
        // row write ran. Look up only this task's own timer obligations by primary key so retained
        // finished wakes are never scanned, and write nothing for timers cancelled in the same turn.
        let fired_timers: Vec<_> = current
            .obligations
            .iter()
            .filter(|obligation| obligation.kind == "timer" && obligation.status != "cancelled")
            .filter_map(|obligation| {
                self.durable_state_store
                    .agent_wake(&obligation.id)
                    .ok()
                    .flatten()
            })
            .filter(|wake| {
                wake.task_id == current.task_id && wake.kind == "timer" && wake.state == "fired"
            })
            .collect();
        let Some(earliest_fired) = fired_timers.iter().min_by_key(|wake| wake.created_at_ms) else {
            return;
        };
        let Some(event) = self
            .durable_state_store
            .agent_inbox_recent(&current.room_id, &current.agent_id, 64)
            .unwrap_or_default()
            .into_iter()
            .find(|event| {
                event.attempted_at_ms.is_some()
                    && event.state != "pending"
                    && !event.is_retired_fire()
                    && event.is_timer_event()
                    && event.payload["after_turn"] == true
                    && fired_timers.iter().any(|wake| wake.id == event.source_id)
            })
        else {
            return;
        };
        let started_at_ms = earliest_fired.created_at_ms;
        let key = wait_merge_key(&current.task_id, started_at_ms);
        if self.latest_wait_row(&current, &key).is_some() {
            return;
        }
        self.write_task_wait_row(
            &current,
            &key,
            serde_json::json!({
                "tool": WAIT_TOOL, "id": key, "work_id": current.task_id, "status": "running", "background": true,
                "input": {"reason": earliest_fired.label, "deadline_ms": earliest_fired.next_due_ms},
                "started_at_ms": started_at_ms, "finished_at_ms": null,
            }),
        );
        self.close_wait_row(&current, &key, &event.kind, &event.source_id, None);
    }

    fn live_detached_timers(
        &self,
        task: &AgentTaskExecution,
    ) -> Vec<crate::durable_state::agent_lifecycle::AgentWake> {
        self.durable_state_store
            .agent_live_wakes_for_agent(&task.room_id, &task.agent_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|wake| {
                wake.task_id == task.task_id
                    && wake.kind == "timer"
                    && matches!(wake.state.as_str(), "scheduled" | "starting" | "running")
            })
            .collect()
    }

    pub fn has_live_detached_timers(&self, task: &AgentTaskExecution) -> bool {
        task.wait.is_none()
            && task.state == ExecutionState::Done
            && !self.live_detached_timers(task).is_empty()
    }

    /// The delivery attempt of `event` (and the rows that share its prompt) ends the waits it ends:
    /// those whose task left Waiting, and those whose source reports its end through an event that
    /// names no task (a child finishing). A message, or an urgent event steering another turn,
    /// leaves the wait going on.
    pub fn record_woken_waits(&self, before: &[AgentTaskExecution], event: &InboxEvent) {
        let _rows = wait_rows_guard();
        let still_waiting = self.waiting_tasks(&event.room_id, &event.agent_id);
        let batch = event
            .prompt_id
            .as_deref()
            .and_then(|prompt| {
                self.durable_state_store
                    .agent_events_for_prompt(&event.room_id, &event.agent_id, prompt)
                    .ok()
            })
            .filter(|batch| !batch.is_empty())
            .unwrap_or_else(|| vec![event.clone()]);
        for task in before {
            let Some(wait) = task.wait.as_ref() else {
                continue;
            };
            let kept = still_waiting.iter().any(|t| {
                t.task_id == task.task_id
                    && t.wait.as_ref().map(|w| w.started_at_ms) == Some(wait.started_at_ms)
            });
            let ended_by = if kept {
                batch
                    .iter()
                    .find(|e| self.event_reports_wait_source(task, e))
            } else {
                Some(event)
            };
            if let Some(ended_by) = ended_by {
                let (kind, label) = self.wait_woken_by_for_event(task, ended_by);
                self.close_wait_row(
                    task,
                    &wait_merge_key(&task.task_id, wait.started_at_ms),
                    kind,
                    &ended_by.source_id,
                    label.as_deref(),
                );
            }
        }
        for e in &batch {
            if !e.is_timer_event() || e.is_retired_fire() {
                continue;
            }
            let Ok(Some(wake)) = self.durable_state_store.agent_wake(&e.source_id) else {
                continue;
            };
            if wake.kind != "timer" || before.iter().any(|t| t.task_id == wake.task_id) {
                continue;
            }
            let Ok(Some(task)) = self.durable_state_store.agent_task(&wake.task_id) else {
                continue;
            };
            if task.state == ExecutionState::Waiting || task.wait.is_some() {
                continue;
            }
            self.close_wait_row(
                &task,
                &format!("{WAIT_ROW_KEY_PREFIX}{}:", task.task_id),
                &e.kind,
                &e.source_id,
                None,
            );
        }
    }

    /// A refused wake did not run: the waits it closed are going on again.
    pub fn record_wake_refused(&self, event: &InboxEvent) {
        let _rows = wait_rows_guard();
        for task in self.waiting_tasks(&event.room_id, &event.agent_id) {
            let Some(wait) = task.wait.as_ref() else {
                continue;
            };
            self.reopen_wait_row(
                &task,
                &wait_merge_key(&task.task_id, wait.started_at_ms),
                event,
            );
        }
        if event.is_timer_event() && !event.is_retired_fire() {
            if let Ok(Some(wake)) = self.durable_state_store.agent_wake(&event.source_id) {
                if wake.kind == "timer" && wake.state != "cancelled" {
                    if let Ok(Some(task)) = self.durable_state_store.agent_task(&wake.task_id) {
                        if task.state == ExecutionState::Done && task.wait.is_none() {
                            self.reopen_wait_row(
                                &task,
                                &format!("{WAIT_ROW_KEY_PREFIX}{}:", task.task_id),
                                event,
                            );
                        }
                    }
                }
            }
        }
    }

    /// The send boundary's cut of `prompt` gave tasks their waits back (row 619): the row each
    /// one's admission completed, through one of the rows the batch was admitted with, runs again,
    /// so the wait's real end completes it with its own time and cause. The cut is read from the
    /// rows it wrote, so every send of the prompt repeats this, after a restart too; a row runs
    /// again only while its task still waits that wait. Only a cut prompt takes the rows' lock:
    /// every send asks, the relay's under its own state lock.
    pub fn record_waits_released(&self, room: &str, agent: &str, prompt: &str) {
        let read_cut = || match self
            .durable_state_store
            .agent_prompt_cut(room, agent, prompt)
        {
            Ok(cut) => cut,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.agent_lifecycle",
                    "the cut's wait rows were not read",
                    serde_json::json!({"agent_id": agent, "prompt_id": prompt, "error": error.to_string()}),
                );
                None
            }
        };
        if read_cut().is_none() {
            return;
        }
        let _rows = wait_rows_guard();
        // The tasks as they are under the lock, which a wake's row write also takes.
        let Some(cut) = read_cut() else {
            return;
        };
        for task in &cut.released {
            let Some(wait) = task.wait.as_ref() else {
                continue;
            };
            if task.state != ExecutionState::Waiting {
                continue;
            }
            let key = wait_merge_key(&task.task_id, wait.started_at_ms);
            for event in &cut.admitted {
                self.reopen_wait_row(task, &key, event);
            }
        }
    }

    /// The event is the end of a source the task's wait is on.
    fn event_reports_wait_source(&self, task: &AgentTaskExecution, event: &InboxEvent) -> bool {
        let Some(wait) = task.wait.as_ref() else {
            return false;
        };
        event.is_source_outcome()
            && self
                .durable_state_store
                .agent_registrations(&task.task_id)
                .unwrap_or_default()
                .iter()
                .any(|registration| {
                    wait.registration_ids.contains(&registration.id)
                        && event.reports_source(&registration.source_id)
                })
    }

    /// A task that ended without a wake (the owner stopped it) closes the row of the wait it was in.
    pub fn record_wait_cancelled(&self, task: &AgentTaskExecution) {
        self.record_wait_ended(task, "cancelled");
    }

    /// Closes the transcript wait row of `task` with `kind` (`cancelled`, `deadline_reached`,
    /// `source_lost`) when its wait ends outside a wake delivery.
    pub fn record_wait_ended(&self, task: &AgentTaskExecution, kind: &str) {
        let _rows = wait_rows_guard();
        self.close_wait_row(
            task,
            &format!("{WAIT_ROW_KEY_PREFIX}{}:", task.task_id),
            kind,
            &task.task_id,
            None,
        );
    }

    /// Maps an inbox wake event to the wait row's `woken_by` kind and optional human-readable
    /// target name, distinguishing removed machines and lost connections from genuine peer wakes.
    fn wait_woken_by_for_event<'a>(
        &self,
        task: &AgentTaskExecution,
        event: &'a InboxEvent,
    ) -> (&'a str, Option<String>) {
        if event.kind == "peer_event" {
            let is_lost = event.occurrence_id.starts_with(
                crate::durable_state::agent_lifecycle::peer_follows::SOURCE_LOST_OCCURRENCE,
            ) || event
                .payload
                .get("event")
                .and_then(serde_json::Value::as_str)
                == Some("source_lost");
            if is_lost {
                if event.occurrence_id.starts_with("source-lost-unpaired-") {
                    return ("machine_removed", None);
                }
                let label = self.wait_row_target_label(task, event);
                if self.is_connection_loss_event(event) {
                    return ("connection_lost", label);
                }
                return ("source_lost", label);
            }
            return ("peer_event", None);
        }
        if event.kind == "source_lost" {
            let label = self.wait_row_target_label(task, event);
            if self.is_connection_loss_event(event) {
                return ("connection_lost", label);
            }
            return ("source_lost", label);
        }
        (event.kind.as_str(), None)
    }

    fn is_connection_loss_event(&self, event: &InboxEvent) -> bool {
        let answer = event.payload.get("public_answer");
        if answer.and_then(|a| a.get("host")).is_some() {
            return true;
        }
        if let Some(reason) = answer
            .and_then(|a| a.get("outcome"))
            .and_then(|o| o.get("reason"))
            .and_then(serde_json::Value::as_str)
        {
            let lower = reason.to_ascii_lowercase();
            if lower.contains("offline")
                || lower.contains("worker kernel")
                || lower.contains("disconnect")
                || lower.contains("connection")
            {
                return true;
            }
        }
        if let Some(agent) = self.agent_for_wait_event(event) {
            if agent.remote_execution().is_some() {
                return true;
            }
        }
        false
    }

    fn agent_for_wait_event(&self, event: &InboxEvent) -> Option<crate::agent::AgentInstance> {
        let candidate = event
            .payload
            .get("public_answer")
            .and_then(|a| a.get("agent_id"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&event.source_id);
        self.agent_store.get_agent(candidate).ok()
    }

    fn wait_row_target_label(
        &self,
        task: &AgentTaskExecution,
        event: &InboxEvent,
    ) -> Option<String> {
        if let Some(agent) = self.agent_for_wait_event(event) {
            if let Some(alias) = agent.alias().map(str::trim).filter(|a| !a.is_empty()) {
                return Some(alias.to_owned());
            }
            if let Some(binding) = agent.remote_execution() {
                if let Some(machine) = self.remote_machine_display_name(binding) {
                    return Some(machine);
                }
            }
            let r = agent.agent_ref().trim();
            if !r.is_empty() && !r.starts_with("agent-") {
                return Some(r.to_owned());
            }
        }
        if let Ok(Some(stored)) = self
            .durable_state_store
            .agent_registration_label_for_source(&task.task_id, &event.source_id)
        {
            let clean = stored
                .strip_prefix("agent ")
                .or_else(|| stored.strip_prefix("sub-agent "))
                .unwrap_or(&stored)
                .trim();
            if !clean.is_empty() {
                return Some(clean.to_owned());
            }
        }
        let mut parts = event.source_id.split('/');
        if let (Some(kernel_id), Some(_room_id), Some(_agent_id), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            if let Some(machine) = self
                .notification_inventory_projection
                .kernel_display_names()
                .get(kernel_id)
                .cloned()
            {
                return Some(machine);
            }
        }
        None
    }

    /// Rewrites the newest row whose key starts with `prefix` as completed, in place, unless it already is.
    fn close_wait_row(
        &self,
        task: &AgentTaskExecution,
        prefix: &str,
        kind: &str,
        source: &str,
        label: Option<&str>,
    ) {
        let Some((key, run, mut row)) = self.latest_wait_row(task, prefix) else {
            return;
        };
        if row["status"] != "running" {
            return;
        }
        row["status"] = "completed".into();
        row["finished_at_ms"] = crate::session::unix_epoch_ms().into();
        let mut woken_by = serde_json::json!({"kind": kind, "source_id": source});
        if let Some(label) = label.map(str::trim).filter(|label| !label.is_empty()) {
            woken_by["label"] = label.into();
        }
        row["woken_by"] = woken_by;
        self.write_wait_row(task, &run, &key, row);
    }

    /// Rewrites a row that `event` closed as running again, in place.
    fn reopen_wait_row(&self, task: &AgentTaskExecution, key: &str, event: &InboxEvent) {
        let Some((key, run, mut row)) = self.latest_wait_row(task, key) else {
            return;
        };
        let (expected_kind, _) = self.wait_woken_by_for_event(task, event);
        if row["status"] != "completed"
            || row["woken_by"]["kind"] != expected_kind
            || row["woken_by"]["source_id"] != event.source_id.as_str()
        {
            return;
        }
        row["status"] = "running".into();
        row["finished_at_ms"] = serde_json::Value::Null;
        row.as_object_mut().map(|row| row.remove("woken_by"));
        self.write_wait_row(task, &run, &key, row);
    }

    /// The newest row whose key starts with `prefix`: its key, run and content.
    fn latest_wait_row(
        &self,
        task: &AgentTaskExecution,
        prefix: &str,
    ) -> Option<(String, String, serde_json::Value)> {
        self.latest_kernel_tool_row(&task.room_id, &task.agent_id, prefix)
    }

    /// The newest kernel-written tool row of the agent whose key starts with `prefix`: its key,
    /// run and content.
    pub fn latest_kernel_tool_row(
        &self,
        room_id: &str,
        agent_id: &str,
        prefix: &str,
    ) -> Option<(String, String, serde_json::Value)> {
        let event = self
            .operational_history_store
            .latest_transcript_by_merge_key_prefix(room_id, agent_id, prefix)
            .ok()??;
        let entry = event.to_session_history_entry()?;
        let row = serde_json::from_str(&entry.text).ok()?;
        Some((
            entry.merge_key.clone()?,
            entry.provider_run_id.clone()?,
            row,
        ))
    }

    /// The agent's tasks whose wait is committed: what a wake can end.
    pub fn waiting_tasks(&self, room: &str, agent: &str) -> Vec<AgentTaskExecution> {
        self.durable_state_store
            .agent_tasks(Some(room), Some(agent))
            .unwrap_or_default()
            .into_iter()
            .filter(|task| task.state == ExecutionState::Waiting && task.wait.is_some())
            .collect()
    }

    /// The row of a wait is written in the run the task waits in.
    fn write_task_wait_row(&self, task: &AgentTaskExecution, key: &str, row: serde_json::Value) {
        let Some(run) = task.provider_run_id.as_deref() else {
            crate::logging::warn_with_fields(
                "daemon.agent_lifecycle",
                "wait row not written: the task has no provider run",
                serde_json::json!({"task_id": task.task_id, "agent_id": task.agent_id}),
            );
            return;
        };
        self.write_wait_row(task, run, key, row);
    }

    fn write_wait_row(
        &self,
        task: &AgentTaskExecution,
        run: &str,
        key: &str,
        row: serde_json::Value,
    ) {
        self.write_kernel_tool_row(&task.room_id, &task.agent_id, run, key, row);
    }

    /// Writes `row` as the tool row `key` of the agent's transcript in `run`, in place of the
    /// row of that key it wrote before, and sends it to every client of the agent.
    pub fn write_kernel_tool_row(
        &self,
        room_id: &str,
        agent_id: &str,
        run: &str,
        key: &str,
        row: serde_json::Value,
    ) {
        let text = row.to_string();
        let entry = SessionHistoryEntry::provider_output(
            room_id,
            run,
            Some(agent_id),
            TerminalOutputKind::ProviderTool,
            Some(key.to_owned()),
            text.clone(),
        );
        let Some(event) = self.upsert_operational_history_row(&entry, key) else {
            return;
        };
        let recipients = self.agent_trace_recipient_attachment_ids(
            room_id,
            Some(agent_id),
            self.attachment_store.list_session_attachment_ids(room_id),
        );
        let recipients =
            self.with_metaagent_trace_recipient_ids(room_id, Some(agent_id), recipients);
        self.terminal_stream
            .fan_out_outputs(vec![TerminalOutputAppend {
                session_id: room_id.to_owned(),
                provider_run_id: run.to_owned(),
                agent_id: Some(agent_id.to_owned()),
                prompt_id: event.prompt_id.clone(),
                prompt_origin: None,
                source_attachment_id: None,
                kind: TerminalOutputKind::ProviderTool,
                merge_key: Some(key.to_owned()),
                sequence: (event.sequence > 0).then_some(event.sequence),
                recipient_attachment_ids: recipients.into(),
                bytes: text.into_bytes(),
                replaces: false,
                continues_replacement: false,
            }]);
        self.notify_metaagent_trace_activity(room_id, Some(agent_id));
    }
}
