// SPDX-License-Identifier: AGPL-3.0-only

//! What a worker still held of a stopped turn when the home had already ended that turn.
//!
//! It is written into the ended turn, in the numbers the home kept free just before the row that
//! says "stopped" (`UnstoppedWorkerRun::rest_from`). So it stands where it would have stood had it
//! come in time: above a next message, also one written meanwhile. The turn stays stopped: nothing
//! is marked unread, nothing makes a sound, and no turn opens.
use super::*;
use crate::durable_state::agent_lifecycle::{self as ledger, Operation, UnstoppedWorkerRun};
use crate::history::SessionHistoryEntry;
use crate::provider_output_policy::output_bounds::MAX_PROVIDER_OUTPUT_RECORD_BYTES;
use crate::provider_output_policy::tool_history::bounded_history_entry;
use crate::terminal::TerminalOutputKind;
use crate::transport::relay_peer::RelayProjectedOutputChunk;

/// More of a stopped child's turn arrived after its parent was told of the end.
pub(super) const CHILD_LATE_OUTPUT_EVENT: &str = "child_late_output";

impl KernelRuntimeState {
    /// Keeps what the worker sent of the stopped turn: once, however often the worker repeats
    /// `delivery`. Written before the delivery is acknowledged, so that a home that ends in
    /// between is sent it again.
    pub(super) async fn keep_rest_of_stopped_turn(
        &self,
        run: &UnstoppedWorkerRun,
        projected_run_id: &str,
        delivery: Option<u64>,
        chunks: Vec<RelayProjectedOutputChunk>,
        notices: Vec<String>,
    ) -> Result<(), DaemonError> {
        // A stop stored by an older program, or for a run lost for another reason, kept no place.
        let Some(rest_from) = run.rest_from else {
            return Ok(());
        };
        if self.owned.session_store.get_session(&run.room_id).is_err() {
            return Ok(());
        }
        let answers = chunks.iter().any(|chunk| {
            chunk.kind == TerminalOutputKind::ProviderOutput
                && !chunk.bytes.iter().all(u8::is_ascii_whitespace)
        });
        let rows: Vec<_> = joined(chunks)
            .into_iter()
            .map(|chunk| {
                SessionHistoryEntry::provider_output(
                    &run.room_id,
                    projected_run_id,
                    Some(&run.agent_id),
                    chunk.kind,
                    chunk.merge_key,
                    String::from_utf8_lossy(&chunk.bytes).into_owned(),
                )
            })
            .chain(notices.into_iter().map(|notice| {
                SessionHistoryEntry::notice(
                    &run.room_id,
                    Some(projected_run_id),
                    Some(&run.agent_id),
                    notice,
                )
            }))
            .filter_map(bounded_history_entry)
            .collect();
        let written = self
            .owned
            .append_rest_of_ended_turn(run, rest_from, delivery, rows)?;
        // Also for rows an earlier attempt wrote: the program may have ended right after them.
        if answers {
            self.tell_parent_of_late_output(run).await?;
        }
        if written {
            self.owned.show_rest_of_ended_turn(run, projected_run_id);
        }
        Ok(())
    }

    /// The parent heard that the child was stopped, without this output. Told once per turn: the
    /// note names the turn, which holds whatever else arrives.
    async fn tell_parent_of_late_output(
        &self,
        run: &UnstoppedWorkerRun,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        let Ok(child) = owned.agent_store.get_agent(&run.agent_id) else {
            return Ok(());
        };
        let Some(parent) = child
            .parent_agent_id()
            .and_then(|id| owned.agent_store.get_agent(id).ok())
            .filter(|parent| !parent.archived())
        else {
            return Ok(());
        };
        // Only a turn that was a child's task was reported to the parent.
        if owned
            .durable_state_store
            .agent_turn_task(&run.room_id, &run.agent_id, &run.home_prompt_id)?
            .is_none()
        {
            return Ok(());
        }
        owned
            .durable_state_store
            .agent_lifecycle(Operation::Occur(ledger::occurrence(
                parent.session_id(),
                parent.id(),
                child.id(),
                &format!("child-late-output-{}", run.home_prompt_id),
                CHILD_LATE_OUTPUT_EVENT,
                serde_json::json!({
                    "child_agent_id": child.id(),
                    "child_alias": child.alias(),
                    "prompt_id": run.home_prompt_id,
                    "message": format!(
                        "The child was stopped. The last output of that turn arrived afterwards \
                         from its machine. Read the child's turn with chariox.history.turn \
                         (agent_ref: {}, turn_ref: {}).",
                        child.id(),
                        run.home_prompt_id,
                    ),
                    "needs_answer": false,
                }),
            )))?;
        // The note is stored. A parent that cannot take it now says nothing about the child, whose
        // next message may wait for this; the sweep delivers what is still pending.
        if let Err(error) =
            Box::pin(self.deliver_agent_inbox(parent.session_id(), parent.id())).await
        {
            crate::logging::warn_with_fields(
                "daemon.agent_lifecycle",
                "a parent was not told of a stopped child's late output yet",
                serde_json::json!({
                    "session_id": parent.session_id(),
                    "agent_id": parent.id(),
                    "child_agent_id": child.id(),
                    "error": crate::secret_redaction::redact_secrets(&error.to_string()),
                }),
            );
        }
        Ok(())
    }
}

impl KernelRuntimeOwnedState {
    /// Says whether anything was written now.
    fn append_rest_of_ended_turn(
        &self,
        run: &UnstoppedWorkerRun,
        rest_from: u64,
        delivery: Option<u64>,
        rows: Vec<SessionHistoryEntry>,
    ) -> Result<bool, DaemonError> {
        if rows.is_empty() {
            return Ok(false);
        }
        let store = &self.operational_history_store;
        let Some(ended) =
            store.load_prompt_settlement_event(&run.room_id, &run.agent_id, &run.home_prompt_id)?
        else {
            return Ok(false);
        };
        let asked = store
            .latest_transcript_by_merge_key_prefix(
                &run.room_id,
                &run.agent_id,
                &format!("prompt:{}", run.home_prompt_id),
            )?
            .filter(|row| row.prompt_id == ended.prompt_id);
        let rows = rows
            .into_iter()
            .map(|mut row| {
                row.timestamp_ms = ended.timestamp_ms;
                let row = self.room_secret_observations.protect_transcript_entry(row);
                let context =
                    self.operational_history_context(&row, Some(&run.home_prompt_id), None, None);
                (row, context)
            })
            .collect();
        let written = {
            let _append_guard = self.transcript_history_append_guard();
            store.append_to_ended_turn(
                rest_from,
                asked.as_ref().unwrap_or(&ended),
                &run.home_prompt_id,
                delivery,
                rows,
            )?
        };
        if self.history_archive_enabled() {
            for event in &written {
                self.enqueue_history_archive_event(event);
            }
        }
        Ok(!written.is_empty())
    }

    /// Lets open windows read the agent's turns again. No output record: it would mark the agent
    /// as working and its output as unread.
    fn show_rest_of_ended_turn(&self, run: &UnstoppedWorkerRun, projected_run_id: &str) {
        let recipients = self.agent_trace_recipient_attachment_ids(
            &run.room_id,
            Some(&run.agent_id),
            self.attachment_store
                .list_session_attachment_ids(&run.room_id),
        );
        self.terminal_stream.record_assistant_message_completion(
            &run.room_id,
            projected_run_id,
            Some(&run.agent_id),
            recipients,
            &format!("late-output:{}", run.home_prompt_id),
            crate::session::unix_epoch_ms(),
        );
    }
}

/// The pieces of one text as one row, up to the size of a row. What no history keeps is left out.
fn joined(chunks: Vec<RelayProjectedOutputChunk>) -> Vec<RelayProjectedOutputChunk> {
    let mut rows: Vec<RelayProjectedOutputChunk> = Vec::new();
    for chunk in chunks {
        if matches!(
            chunk.kind,
            TerminalOutputKind::PromptEcho | TerminalOutputKind::ProviderTerminal
        ) || chunk.bytes.is_empty()
        {
            continue;
        }
        let is_text = matches!(
            chunk.kind,
            TerminalOutputKind::ProviderOutput | TerminalOutputKind::ProviderReasoning
        );
        match rows.last_mut().filter(|row| {
            is_text
                && row.kind == chunk.kind
                && row.merge_key == chunk.merge_key
                && row.bytes.len() + chunk.bytes.len() <= MAX_PROVIDER_OUTPUT_RECORD_BYTES
        }) {
            Some(row) => row.bytes.extend_from_slice(&chunk.bytes),
            None => rows.push(chunk),
        }
    }
    rows
}
