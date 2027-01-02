// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Durable worker-side retention of finished leased turns across ordinary restarts.
//!
//! Ordinary restarts drop live execution leases, leased agents, and running provider
//! processes (`leased_agent_count == 0`). When a leased turn already finished on this
//! worker before the restart (its durable `PromptSettlement` exists in operational
//! history), this module lets the authorized home kernel still drain that finished
//! turn's answer, completion, and settled accounting once the two machines reconnect.
//! In-flight turns that did not finish before restart have no durable settlement and
//! continue to report `LeasedAgentNotFound`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::durable_state::worker_prompt_receipts::{
    WorkerPromptReceiptPhase, WorkerPromptReceiptRecord,
};
use crate::error::DaemonError;
use crate::history::{PromptEnding, SessionHistoryEntryKind};
use crate::provider::RuntimeProviderRun;
use crate::terminal::TerminalOutputKind;
use crate::transport::relay_peer::{
    RelayPeerEvent, RelayProjectedCompletion, RelayProjectedOutputChunk,
};

use super::projection::{
    leased_provider_run_completion_key_for, leased_provider_run_history_chunk_key_for,
    leased_provider_run_stream_key_for,
};
use super::projection_delivery::DrainedLeasedProjection;
use super::RemoteLeaseRuntime;

const BINDING_EVENT: &str = "remote_lease.leased_agent_binding";
const PROVIDER_RUN_EVENT: &str = "remote_lease.leased_provider_run";
const MAX_RETAINED_PROVIDER_RUNS_PER_AGENT: usize = 32;

/// Loads all `(home_kernel_id, home_session_id, home_agent_id)` identities that previously held
/// a leased agent on this worker before boot. Used during unidentified move-journal recovery so
/// pre-existing moved/remote agents cannot bypass the hold by recreating a fresh lease.
pub(crate) fn load_pre_boot_remote_agent_keys(
    durable_state: &crate::durable_state::DurableKernelStateStore,
) -> Result<std::collections::HashSet<(String, String, String)>, DaemonError> {
    let mut keys = std::collections::HashSet::new();
    for event in durable_state.load_events_by_kind(BINDING_EVENT)? {
        let record: RetainedLeasedAgentBindingEvent = serde_json::from_value(event.payload)
            .map_err(|error| DaemonError::LocalTransport {
                operation: "load pre-boot remote agent keys",
                message: error.to_string(),
            })?;
        if let Some(binding) = record.binding {
            keys.insert((
                binding.home_kernel_id,
                binding.home_session_id,
                binding.home_agent_id,
            ));
        }
    }
    Ok(keys)
}

/// Public mapping from a leased agent to its home and backing coordinates, kept past restart
/// solely to serve turns that already finished before restart. Never restores a live lease,
/// live agent, provider process, or sudo grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainedLeasedAgentBinding {
    pub execution_lease_id: String,
    pub home_kernel_id: String,
    pub home_session_id: String,
    pub home_agent_id: String,
    pub backing_session_id: String,
    pub backing_agent_id: String,
    pub provider: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RetainedLeasedAgentBindingEvent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding: Option<RetainedLeasedAgentBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RetainedLeasedProviderRun {
    execution_lease_id: String,
    run: RuntimeProviderRun,
}

/// A leased turn that durably finished on this worker before an ordinary restart.
#[derive(Debug, Clone)]
pub struct FinishedLeasedTurn {
    pub binding: RetainedLeasedAgentBinding,
    pub home_prompt_id: String,
    pub backing_prompt_id: String,
    pub admitted_provider_run_id: String,
    pub final_provider_run_id: String,
    /// Full chronological run chain for this turn (`A -> B -> C`), including any intermediate
    /// successor runs home may have followed before disconnecting.
    pub provider_run_ids: Vec<String>,
    pub ending: PromptEnding,
}

impl FinishedLeasedTurn {
    pub fn contains_run(&self, provider_run_id: &str) -> bool {
        self.provider_run_ids
            .iter()
            .any(|run_id| run_id == provider_run_id)
    }
}

struct PreparedFinishedTurnRecovery {
    home_kernel_id: String,
    event: RelayPeerEvent,
    completion_key: Option<String>,
    projected_notice_sequences: Vec<u64>,
    cursor_batches: Vec<crate::history::leased_projection::LeasedProjectionCursorBatch>,
}

impl RemoteLeaseRuntime<'_> {
    pub fn retain_leased_agent_binding(
        &self,
        leased_agent_id: &str,
        binding: &RetainedLeasedAgentBinding,
    ) -> Result<(), DaemonError> {
        self.app.durable_state_store().append_event(
            BINDING_EVENT,
            Some(leased_agent_id.to_string()),
            serde_json::json!(RetainedLeasedAgentBindingEvent {
                binding: Some(binding.clone()),
            }),
        )?;
        Ok(())
    }

    /// Marks an explicitly destroyed leased agent's binding retired so post-restart recovery
    /// never resurrects a deleted agent.
    pub fn retire_leased_agent_binding(&self, leased_agent_id: &str) -> Result<(), DaemonError> {
        self.app.durable_state_store().append_event(
            BINDING_EVENT,
            Some(leased_agent_id.to_string()),
            serde_json::json!(RetainedLeasedAgentBindingEvent { binding: None }),
        )?;
        Ok(())
    }

    pub fn retained_leased_agent_binding(
        &self,
        leased_agent_id: &str,
    ) -> Result<Option<RetainedLeasedAgentBinding>, DaemonError> {
        self.app
            .durable_state_store()
            .load_subject_events_by_kind(leased_agent_id, BINDING_EVENT, 1)?
            .pop()
            .map(|event| {
                serde_json::from_value::<RetainedLeasedAgentBindingEvent>(event.payload)
                    .map(|record| record.binding)
                    .map_err(|error| DaemonError::LocalTransport {
                        operation: "restore leased agent binding",
                        message: error.to_string(),
                    })
            })
            .transpose()
            .map(Option::flatten)
    }

    pub fn retain_leased_provider_run(
        &self,
        leased_agent_id: &str,
        execution_lease_id: &str,
        run: &RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let record = RetainedLeasedProviderRun {
            execution_lease_id: execution_lease_id.to_string(),
            run: run.ended_projection_identity(),
        };
        self.app.durable_state_store().append_event(
            PROVIDER_RUN_EVENT,
            Some(leased_agent_id.to_string()),
            serde_json::json!(record),
        )?;
        Ok(())
    }

    pub fn retained_leased_provider_run(
        &self,
        leased_agent_id: &str,
        execution_lease_id: &str,
        provider_run_id: &str,
    ) -> Result<Option<RuntimeProviderRun>, DaemonError> {
        let events = self.app.durable_state_store().load_subject_events_by_kind(
            leased_agent_id,
            PROVIDER_RUN_EVENT,
            MAX_RETAINED_PROVIDER_RUNS_PER_AGENT,
        )?;
        for event in events.into_iter().rev() {
            let Ok(record) = serde_json::from_value::<RetainedLeasedProviderRun>(event.payload)
            else {
                continue;
            };
            if record.execution_lease_id == execution_lease_id && record.run.id() == provider_run_id
            {
                return Ok(Some(record.run.ended_projection_identity()));
            }
        }
        Ok(None)
    }

    /// Finds the finished turn for `(leased_agent_id, home_prompt_id)` if the worker durably
    /// settled it before restart. Returns `Ok(None)` if the agent was never bound, was explicitly
    /// destroyed, or the turn did not finish before restart.
    pub fn find_finished_leased_turn_for_prompt(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
    ) -> Result<Option<FinishedLeasedTurn>, DaemonError> {
        let Some(binding) = self.retained_leased_agent_binding(leased_agent_id)? else {
            return Ok(None);
        };
        let Some(record) = self
            .app
            .worker_prompt_receipts
            .get(leased_agent_id, home_prompt_id)
            .cloned()
        else {
            return Ok(None);
        };
        self.resolve_finished_turn_for_receipt(leased_agent_id, &binding, &record)
    }

    /// Finds the finished turn matching `(leased_agent_id, requested_provider_run_id)` after
    /// restart. If a newer accepted turn on the same leased agent did NOT finish before restart,
    /// returns `Ok(None)` so an in-flight lost turn is never masked by an older finished turn.
    pub fn find_finished_leased_turn_for_run(
        &self,
        leased_agent_id: &str,
        requested_provider_run_id: &str,
    ) -> Result<Option<FinishedLeasedTurn>, DaemonError> {
        let Some(binding) = self.retained_leased_agent_binding(leased_agent_id)? else {
            return Ok(None);
        };
        let accepted: Vec<WorkerPromptReceiptRecord> = self
            .app
            .worker_prompt_receipts
            .accepted_records_for_leased_agent(leased_agent_id)
            .into_iter()
            .filter(|record| record.receipt.execution_lease_id == binding.execution_lease_id)
            .cloned()
            .collect();
        if accepted.is_empty() {
            return Ok(None);
        }
        // Only the latest accepted turn can still be awaiting delivery on this leased agent.
        // If a newer turn was accepted and did not finish before restart, the worker genuinely
        // lost that active turn and must report LeasedAgentNotFound.
        let Some(latest) = accepted.last() else {
            return Ok(None);
        };
        let Some(latest_finished) =
            self.resolve_finished_turn_for_receipt(leased_agent_id, &binding, latest)?
        else {
            return Ok(None);
        };
        if latest_finished.contains_run(requested_provider_run_id) {
            return Ok(Some(latest_finished));
        }
        // Fallback: if home asks specifically about an earlier finished turn (for example,
        // reconciling a stopped run whose run id was already superseded), match it explicitly.
        for record in accepted.iter().rev().skip(1) {
            let Some(finished) =
                self.resolve_finished_turn_for_receipt(leased_agent_id, &binding, record)?
            else {
                continue;
            };
            if finished.contains_run(requested_provider_run_id) {
                return Ok(Some(finished));
            }
        }
        Ok(None)
    }

    pub fn has_retained_finished_turn_or_delivery(
        &mut self,
        leased_agent_id: &str,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        if self
            .projection_delivery(leased_agent_id)
            .has_unacknowledged_for_run(provider_run_id)
        {
            return Ok(true);
        }
        Ok(self
            .find_finished_leased_turn_for_run(leased_agent_id, provider_run_id)?
            .is_some())
    }

    pub fn retained_unacknowledged_matches_finished_run(
        &self,
        leased_agent_id: &str,
        requested_provider_run_id: &str,
        retained_provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let Some(finished) =
            self.find_finished_leased_turn_for_run(leased_agent_id, requested_provider_run_id)?
        else {
            return Ok(false);
        };
        Ok(finished.contains_run(retained_provider_run_id))
    }

    /// Prepares the unprojected answer chunks, completion, and cursor batches for a finished turn
    /// without mutating SQLite or in-memory delivery state yet.
    fn prepare_finished_leased_turn_recovery(
        &mut self,
        leased_agent_id: &str,
        requested_provider_run_id: &str,
        replay_settled_completion: bool,
    ) -> Result<Option<PreparedFinishedTurnRecovery>, DaemonError> {
        let Some(turn) =
            self.find_finished_leased_turn_for_run(leased_agent_id, requested_provider_run_id)?
        else {
            return Err(DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            });
        };
        let history_store = self.app.operational_history_store();
        let mut output_chunks = Vec::new();
        let mut cursor_batches = Vec::new();
        // Drain every run in the turn's chronological chain (`A -> B -> C`) so no pre-relaunch
        // or intermediate successor output is left behind.
        for run_id in &turn.provider_run_ids {
            let projection_id = format!(
                "{}:{}:{run_id}",
                turn.binding.backing_session_id, turn.binding.backing_agent_id
            );
            let mut history_cursor = history_store.load_leased_projection_cursor(&projection_id)?;
            let initial_cursor = history_cursor.clone();
            let history_events = history_store.load_leased_projection_history(
                &turn.binding.backing_session_id,
                &turn.binding.backing_agent_id,
                run_id,
                history_cursor.committed_sequence,
            )?;
            let mut projected_stream_keys = BTreeSet::new();
            let mut history_keys = Vec::new();
            let mut emitted_output_for_run = false;
            for (committed_sequence, event) in history_events {
                history_cursor.committed_sequence = committed_sequence;
                let Some(entry) = event.to_session_history_entry() else {
                    continue;
                };
                if entry.is_external_provider_observed()
                    || entry.provider_run_id.as_deref() != Some(run_id.as_str())
                    || entry.kind != SessionHistoryEntryKind::ProviderOutput
                {
                    continue;
                }
                let chunk = RelayProjectedOutputChunk {
                    kind: TerminalOutputKind::ProviderOutput,
                    merge_key: entry.merge_key.clone(),
                    bytes: entry.text.as_bytes().to_vec(),
                };
                let snapshot_key = leased_provider_run_history_chunk_key_for(
                    &turn.binding.backing_session_id,
                    run_id,
                    &chunk,
                );
                let stream_key = leased_provider_run_stream_key_for(
                    &turn.binding.backing_session_id,
                    Some(turn.home_prompt_id.as_str()),
                    run_id,
                    &chunk,
                );
                let stream_projected = projected_stream_keys.contains(&stream_key)
                    || history_store.leased_projection_key_exists(&stream_key)?;
                let already_projected = stream_projected
                    || history_store.leased_projection_key_exists(&snapshot_key)?;
                if !already_projected {
                    projected_stream_keys.insert(stream_key.clone());
                    output_chunks.push(chunk);
                    emitted_output_for_run = true;
                }
                history_keys.push(crate::history::leased_projection::ProjectedHistoryKeys {
                    event_id: event.event_id,
                    stream_key: (!already_projected || stream_projected).then_some(stream_key),
                    snapshot_key,
                });
            }
            if emitted_output_for_run {
                history_cursor.output_prompt_key = Some(turn.home_prompt_id.clone());
            }
            if history_cursor != initial_cursor || !history_keys.is_empty() {
                cursor_batches.push(
                    crate::history::leased_projection::LeasedProjectionCursorBatch {
                        projection_id,
                        cursor: history_cursor,
                        history_keys,
                    },
                );
            }
        }

        let worker_assessment_key = format!("completion-assessment:{}", turn.backing_prompt_id);
        let home_assessment_key = format!("completion-assessment:home:{}", turn.home_prompt_id);
        output_chunks.retain_mut(|chunk| {
            if !chunk
                .merge_key
                .as_deref()
                .is_some_and(|key| key.starts_with("completion-assessment:"))
            {
                return true;
            }
            if chunk.merge_key.as_deref() != Some(worker_assessment_key.as_str()) {
                return false;
            }
            chunk.merge_key = Some(home_assessment_key.clone());
            true
        });

        let delivery = self.projection_delivery(leased_agent_id).clone();
        let mut notices = Vec::new();
        let mut projected_notice_sequences = Vec::new();
        let history_notices = history_store.load_leased_projection_notices(
            &turn.binding.backing_session_id,
            &turn.binding.backing_agent_id,
            delivery.notice_floor_committed_sequence(),
        )?;
        for (_committed_sequence, event) in history_notices {
            let Some(entry) = event.to_session_history_entry() else {
                continue;
            };
            let notice_kind = entry.notice_kind.unwrap_or_default();
            if entry.is_external_provider_observed()
                || entry.kind != SessionHistoryEntryKind::Notice
                || notice_kind == crate::history::RuntimeNoticeKind::Internal
                || !entry
                    .agent_id
                    .as_deref()
                    .is_none_or(|agent_id| agent_id == turn.binding.backing_agent_id)
                || !entry
                    .provider_run_id
                    .as_deref()
                    .is_none_or(|run_id| turn.contains_run(run_id))
                || delivery.is_notice_projected(event.sequence)
            {
                continue;
            }
            projected_notice_sequences.push(event.sequence);
            notices.push(crate::transport::relay_peer::RelayProjectedNotice::new(
                entry.text,
                notice_kind,
            ));
        }

        let message_id = format!("prompt-complete:{}", turn.backing_prompt_id);
        let completion_key = leased_provider_run_completion_key_for(
            &turn.binding.backing_session_id,
            &turn.final_provider_run_id,
            &message_id,
        );
        let already_projected = delivery.is_completion_projected(&completion_key);
        let mut completions = Vec::new();
        let mut noted_completion_key = None;
        if !already_projected || replay_settled_completion {
            let model_usage = history_store
                .turn_model_usage(
                    &turn.binding.backing_session_id,
                    &turn.binding.backing_agent_id,
                    &turn.backing_prompt_id,
                    &turn.final_provider_run_id,
                )
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "could not read retained leased model usage");
                    Vec::new()
                });
            let background_notifications = self
                .app
                .durable_state_store()
                .provider_background_notifications(
                    &turn.final_provider_run_id,
                    &turn.backing_prompt_id,
                )?;
            completions.push(RelayProjectedCompletion {
                model_usage,
                background_notifications,
                failure: turn
                    .ending
                    .outcome
                    .is_error()
                    .then_some(turn.ending.outcome),
                message_id,
                completed_at_ms: turn.ending.ended_at_ms,
                home_prompt_id: Some(turn.home_prompt_id.clone()),
                provider_termination: None,
            });
            noted_completion_key = Some(completion_key);
        }

        if output_chunks.is_empty() && notices.is_empty() && completions.is_empty() {
            return Ok(None);
        }

        let provider_run = self.retained_leased_provider_run(
            leased_agent_id,
            &turn.binding.execution_lease_id,
            &turn.final_provider_run_id,
        )?;
        Ok(Some(PreparedFinishedTurnRecovery {
            home_kernel_id: turn.binding.home_kernel_id,
            event: RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: turn.binding.home_session_id,
                home_agent_id: turn.binding.home_agent_id,
                provider_run_id: turn.final_provider_run_id,
                provider_run,
                prompts: Vec::new(),
                output_chunks,
                notices,
                completions,
            },
            completion_key: noted_completion_key,
            projected_notice_sequences,
            cursor_batches,
        }))
    }

    /// Drains any unprojected answer text and the completion of a turn that durably finished
    /// on this worker before an ordinary restart, committing the delivery payload atomically
    /// with its history cursors and dedupe keys.
    pub fn drain_acknowledged_finished_leased_turn_after_restart(
        &mut self,
        leased_agent_id: &str,
        requested_provider_run_id: &str,
        replay_settled_completion: bool,
    ) -> Result<Option<DrainedLeasedProjection>, DaemonError> {
        let Some(prepared) = self.prepare_finished_leased_turn_recovery(
            leased_agent_id,
            requested_provider_run_id,
            replay_settled_completion,
        )?
        else {
            return Ok(None);
        };
        let drained = self.commit_recovered_projection_delivery(
            leased_agent_id,
            requested_provider_run_id,
            prepared.event,
            prepared.completion_key,
            &prepared.projected_notice_sequences,
            &prepared.cursor_batches,
        )?;
        Ok(Some(drained))
    }

    /// Unacknowledged drain path (for internal callers/tests): still commits cursor updates and
    /// retains the delivery payload atomically.
    pub fn drain_finished_leased_turn_after_restart(
        &mut self,
        leased_agent_id: &str,
        requested_provider_run_id: &str,
        replay_settled_completion: bool,
    ) -> Result<Option<(String, RelayPeerEvent)>, DaemonError> {
        let Some(prepared) = self.prepare_finished_leased_turn_recovery(
            leased_agent_id,
            requested_provider_run_id,
            replay_settled_completion,
        )?
        else {
            return Ok(None);
        };
        let home_kernel_id = prepared.home_kernel_id;
        let drained = self.commit_recovered_projection_delivery(
            leased_agent_id,
            requested_provider_run_id,
            prepared.event,
            prepared.completion_key,
            &prepared.projected_notice_sequences,
            &prepared.cursor_batches,
        )?;
        Ok(Some((home_kernel_id, drained.event)))
    }

    fn retained_provider_run_ids_in_order(
        &self,
        leased_agent_id: &str,
        execution_lease_id: &str,
    ) -> Result<Vec<String>, DaemonError> {
        let events = self.app.durable_state_store().load_subject_events_by_kind(
            leased_agent_id,
            PROVIDER_RUN_EVENT,
            MAX_RETAINED_PROVIDER_RUNS_PER_AGENT,
        )?;
        let mut ids = Vec::new();
        for event in events {
            let Ok(record) = serde_json::from_value::<RetainedLeasedProviderRun>(event.payload)
            else {
                continue;
            };
            if record.execution_lease_id != execution_lease_id {
                continue;
            }
            let run_id = record.run.id().to_string();
            if !ids.contains(&run_id) {
                ids.push(run_id);
            }
        }
        Ok(ids)
    }

    fn resolve_finished_turn_for_receipt(
        &self,
        leased_agent_id: &str,
        binding: &RetainedLeasedAgentBinding,
        record: &WorkerPromptReceiptRecord,
    ) -> Result<Option<FinishedLeasedTurn>, DaemonError> {
        if record.receipt.phase != WorkerPromptReceiptPhase::Accepted
            || record.receipt.execution_lease_id != binding.execution_lease_id
        {
            return Ok(None);
        }
        let Some(backing_prompt_id) = record.backing_prompt_id.as_deref() else {
            return Ok(None);
        };
        let Some(admitted_provider_run_id) = record.receipt.worker_provider_run_id.as_deref()
        else {
            return Ok(None);
        };
        let Some((ending, settled_run_id)) = self
            .app
            .operational_history_store()
            .prompt_ending_with_run(
                &binding.backing_session_id,
                &binding.backing_agent_id,
                backing_prompt_id,
            )?
        else {
            return Ok(None);
        };
        let final_provider_run_id = settled_run_id
            .filter(|run_id| !run_id.trim().is_empty())
            .unwrap_or_else(|| admitted_provider_run_id.to_string());
        let retained_runs =
            self.retained_provider_run_ids_in_order(leased_agent_id, &binding.execution_lease_id)?;
        let mut provider_run_ids = Vec::new();
        if let (Some(start), Some(end)) = (
            retained_runs
                .iter()
                .position(|id| id == admitted_provider_run_id),
            retained_runs
                .iter()
                .rposition(|id| id == &final_provider_run_id),
        ) {
            if start <= end {
                for id in &retained_runs[start..=end] {
                    if !provider_run_ids.contains(id) {
                        provider_run_ids.push(id.clone());
                    }
                }
            }
        }
        if !provider_run_ids
            .iter()
            .any(|id| id == admitted_provider_run_id)
        {
            provider_run_ids.insert(0, admitted_provider_run_id.to_string());
        }
        if !provider_run_ids.contains(&final_provider_run_id) {
            provider_run_ids.push(final_provider_run_id.clone());
        }
        Ok(Some(FinishedLeasedTurn {
            binding: binding.clone(),
            home_prompt_id: record.receipt.home_prompt_id.clone(),
            backing_prompt_id: backing_prompt_id.to_string(),
            admitted_provider_run_id: admitted_provider_run_id.to_string(),
            final_provider_run_id,
            provider_run_ids,
            ending,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{DaemonApp, LeaseCallerBinding};
    use crate::config::DaemonConfig;
    use crate::history::{HistoryEventTurnContext, SessionHistoryEntry};
    use crate::provider::ProviderRunState;
    use crate::transport::relay_peer::{LeasedPromptReceiptPhase, RemoteGitTurnContext};

    fn worker_config() -> DaemonConfig {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config
    }

    fn caller() -> LeaseCallerBinding {
        LeaseCallerBinding {
            home_kernel_id: "home-kernel".into(),
            authenticated_machine_id: "home-machine".into(),
            owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            realm_id: "home-realm".into(),
            public_key_thumbprint: "home-key".into(),
        }
    }

    fn home_turn(home_prompt_id: &str) -> RemoteGitTurnContext {
        RemoteGitTurnContext {
            home_session_id: "home-session".into(),
            home_agent_id: "home-agent".into(),
            home_prompt_id: home_prompt_id.into(),
            home_turn_id: format!("turn-{home_prompt_id}"),
            source_attachment_id: None,
            workspace_live_sync_mode: None,
            prompt_origin: Some(crate::session::PromptOrigin::Chariox),
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            prompt_summary: "leased prompt".into(),
        }
    }

    fn setup_leased_turn(
        app: &mut DaemonApp,
        home_prompt_id: &str,
    ) -> (crate::execution_lease::LeasedAgent, String, String) {
        let lease = RemoteLeaseRuntime::new(app)
            .create_bound_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                crate::session::DEFAULT_LOCAL_USER_ID,
                caller(),
            )
            .expect("execution lease");
        let leased = RemoteLeaseRuntime::new(app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent");
        RemoteLeaseRuntime::new(app)
            .begin_leased_prompt_receipt(&leased.id, home_prompt_id)
            .expect("begin leased prompt receipt");
        let (run_id, _) = RemoteLeaseRuntime::new(app)
            .submit_leased_prompt_with_workflow_context(
                &leased.id,
                "do work\n",
                Vec::new(),
                None,
                Some(home_turn(home_prompt_id)),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .expect("submit leased prompt");
        let backing_prompt_id = app
            .worker_prompt_receipts
            .get(&leased.id, home_prompt_id)
            .and_then(|record| record.backing_prompt_id.clone())
            .expect("backing prompt id persisted");
        (leased, run_id, backing_prompt_id)
    }

    fn finish_turn_in_history(
        app: &DaemonApp,
        leased: &crate::execution_lease::LeasedAgent,
        run_id: &str,
        backing_prompt_id: &str,
        answer_text: &str,
    ) {
        let entry = SessionHistoryEntry::provider_output(
            &leased.backing_session_id,
            run_id,
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some(format!("msg-{backing_prompt_id}")),
            answer_text,
        );
        app.operational_history_store()
            .append_transcript(
                &entry,
                HistoryEventTurnContext {
                    session_id: Some(leased.backing_session_id.clone()),
                    agent_id: Some(leased.backing_agent_id.clone()),
                    provider_run_id: Some(run_id.to_string()),
                    prompt_id: Some(backing_prompt_id.to_string()),
                    turn_id: Some(backing_prompt_id.to_string()),
                    ..Default::default()
                },
            )
            .expect("append answer");
        app.operational_history_store().record_prompt_settlement(
            false,
            &leased.backing_session_id,
            &leased.backing_agent_id,
            backing_prompt_id,
            Some(run_id),
            crate::session::unix_epoch_ms(),
            "completed",
            None,
        );
    }

    fn ordinary_restart(app: DaemonApp, config: &DaemonConfig) -> DaemonApp {
        drop(app);
        let restarted = DaemonApp::bootstrap(config.clone()).expect("worker restart");
        assert_eq!(
            restarted.leased_agents.len(),
            0,
            "ordinary restart must not restore live leased agents"
        );
        restarted
    }

    #[test]
    fn finished_turn_answer_and_completion_survive_ordinary_worker_restart() {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let (leased, run_id, backing_prompt_id) = setup_leased_turn(&mut app, "home-prompt-1");
        finish_turn_in_history(
            &app,
            &leased,
            &run_id,
            &backing_prompt_id,
            "Answer finished before restart",
        );

        let mut restarted = ordinary_restart(app, &config);
        assert!(RemoteLeaseRuntime::new(&mut restarted)
            .authorize_leased_agent_caller(&leased.id, &caller())
            .is_ok());
        let receipt = RemoteLeaseRuntime::new(&mut restarted)
            .leased_prompt_receipt(&leased.id, "home-prompt-1")
            .expect("receipt query")
            .expect("receipt exists");
        assert_eq!(receipt.phase, LeasedPromptReceiptPhase::Completed);

        let drained = RemoteLeaseRuntime::new(&mut restarted)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, true, 0)
            .expect("drain succeeds after ordinary restart")
            .expect("finished projection returned");
        assert_eq!(drained.sequence, 1);
        let RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id,
            home_agent_id,
            provider_run_id,
            output_chunks,
            completions,
            ..
        } = drained.event;
        assert_eq!(home_session_id, "home-session");
        assert_eq!(home_agent_id, "home-agent");
        assert_eq!(provider_run_id, run_id);
        let texts: Vec<String> = output_chunks
            .into_iter()
            .map(|c| String::from_utf8_lossy(&c.bytes).into_owned())
            .collect();
        assert_eq!(texts, vec!["Answer finished before restart".to_string()]);
        assert_eq!(completions.len(), 1);
        assert_eq!(
            completions[0].home_prompt_id.as_deref(),
            Some("home-prompt-1")
        );

        // Lost reply retry (ack still 0) replays the exact same projection.
        let retry = RemoteLeaseRuntime::new(&mut restarted)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, true, 0)
            .expect("retry succeeds")
            .expect("unacknowledged projection replayed");
        assert_eq!(retry.sequence, 1);

        // Once acknowledged, output is never sent twice.
        let after_ack = RemoteLeaseRuntime::new(&mut restarted)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, false, 1)
            .expect("after ack succeeds");
        assert!(after_ack.is_none());
    }

    #[test]
    fn unfinished_newer_turn_still_reports_leased_agent_not_found_after_ordinary_restart() {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let (leased, run_id, bp1) = setup_leased_turn(&mut app, "home-prompt-1");
        finish_turn_in_history(&app, &leased, &run_id, &bp1, "Turn 1 answer");
        let _ = app.complete_active_prompt(
            &leased.backing_session_id,
            &leased.backing_agent_id,
            Some(&run_id),
        );
        // Submit Turn 2 on the same run and restart BEFORE Turn 2 finishes.
        RemoteLeaseRuntime::new(&mut app)
            .begin_leased_prompt_receipt(&leased.id, "home-prompt-2")
            .expect("begin turn 2 receipt");
        let (run_id_2, _) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt_with_workflow_context(
                &leased.id,
                "second prompt\n",
                Vec::new(),
                None,
                Some(home_turn("home-prompt-2")),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .expect("submit turn 2");
        assert_eq!(run_id_2, run_id);

        let mut restarted = ordinary_restart(app, &config);
        let receipt_2 = RemoteLeaseRuntime::new(&mut restarted)
            .leased_prompt_receipt(&leased.id, "home-prompt-2")
            .expect("receipt query")
            .expect("receipt exists");
        assert_eq!(receipt_2.phase, LeasedPromptReceiptPhase::Active);

        let err = RemoteLeaseRuntime::new(&mut restarted)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, true, 0)
            .expect_err("unfinished turn 2 must report LeasedAgentNotFound");
        assert!(matches!(err, DaemonError::LeasedAgentNotFound { .. }));
    }

    #[test]
    fn finished_turn_on_successor_run_survives_ordinary_restart() {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let (leased, admitted_run_id, backing_prompt_id) =
            setup_leased_turn(&mut app, "home-prompt-succ");
        let mut successor = app
            .providers
            .get_run(&admitted_run_id)
            .expect("admitted run")
            .handover_identity();
        // Simulate a successor run ID with a secret token that must be stripped on persistence.
        let mut successor_json = serde_json::to_value(&successor).unwrap();
        successor_json["id"] = serde_json::json!("provider-run-successor");
        successor_json["runtime_mcp_auth_token"] = serde_json::json!("secret-token-must-strip");
        successor = serde_json::from_value(successor_json).unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .retain_leased_provider_run(&leased.id, &leased.lease_id, &successor)
            .expect("retain successor run");
        finish_turn_in_history(
            &app,
            &leased,
            "provider-run-successor",
            &backing_prompt_id,
            "Answer on successor run",
        );

        let mut restarted = ordinary_restart(app, &config);
        // Home still names the admitted run ID.
        let drained = RemoteLeaseRuntime::new(&mut restarted)
            .drain_acknowledged_leased_runtime_projection(
                &leased.id,
                &admitted_run_id,
                true,
                true,
                0,
            )
            .expect("drain via admitted run succeeds")
            .expect("projection returned");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run_id,
            provider_run,
            output_chunks,
            completions,
            ..
        } = drained.event;
        assert_eq!(provider_run_id, "provider-run-successor");
        let run = provider_run.expect("ended successor run included for home rebind");
        assert_eq!(run.id(), "provider-run-successor");
        assert_eq!(run.state(), ProviderRunState::Ended);
        assert!(
            run.runtime_mcp_auth_token().is_none(),
            "retained run must never persist runtime auth tokens"
        );
        let texts: Vec<String> = output_chunks
            .into_iter()
            .map(|c| String::from_utf8_lossy(&c.bytes).into_owned())
            .collect();
        assert_eq!(texts, vec!["Answer on successor run".to_string()]);
        assert_eq!(completions.len(), 1);
        assert_eq!(
            completions[0].home_prompt_id.as_deref(),
            Some("home-prompt-succ")
        );
    }

    #[test]
    fn lost_drain_reply_before_ordinary_restart_is_replayed_after_restart() {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let (leased, run_id, backing_prompt_id) = setup_leased_turn(&mut app, "home-prompt-lost");
        finish_turn_in_history(
            &app,
            &leased,
            &run_id,
            &backing_prompt_id,
            "Answer whose drain reply was lost",
        );
        let _ = app.complete_active_prompt(
            &leased.backing_session_id,
            &leased.backing_agent_id,
            Some(&run_id),
        );
        // Home drains once (advancing history_cursor in SQLite), but the reply is lost (ack stays 0).
        let first = RemoteLeaseRuntime::new(&mut app)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, false, true, 0)
            .expect("first drain")
            .expect("first projection");
        assert_eq!(first.sequence, 1);

        // Worker restarts before home could acknowledge seq 1.
        let mut restarted = ordinary_restart(app, &config);
        let replayed = RemoteLeaseRuntime::new(&mut restarted)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, true, 0)
            .expect("post-restart replay succeeds")
            .expect("unacknowledged projection survives ordinary restart");
        assert_eq!(replayed.sequence, 1);
        let RelayPeerEvent::LeasedRuntimeProjection { output_chunks, .. } = replayed.event;
        let texts: Vec<String> = output_chunks
            .into_iter()
            .map(|c| String::from_utf8_lossy(&c.bytes).into_owned())
            .collect();
        assert_eq!(texts, vec!["Answer whose drain reply was lost".to_string()]);
    }

    #[test]
    fn explicitly_destroyed_leased_agent_does_not_serve_finished_turn_after_restart() {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let (leased, run_id, backing_prompt_id) =
            setup_leased_turn(&mut app, "home-prompt-destroyed");
        finish_turn_in_history(
            &app,
            &leased,
            &run_id,
            &backing_prompt_id,
            "Answer of destroyed agent",
        );
        let mut destroyed = false;
        for _ in 0..40 {
            match RemoteLeaseRuntime::new(&mut app).destroy_leased_agent(&leased.id) {
                Ok(()) => {
                    destroyed = true;
                    break;
                }
                Err(DaemonError::AgentWorkerCleanup { .. }) => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(other) => panic!("destroy leased agent: {other:?}"),
            }
        }
        assert!(destroyed, "leased agent should finish cleanup");

        let mut restarted = ordinary_restart(app, &config);
        let err = RemoteLeaseRuntime::new(&mut restarted)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, true, 0)
            .expect_err("destroyed leased agent must remain absent after restart");
        assert!(matches!(err, DaemonError::LeasedAgentNotFound { .. }));
    }

    #[test]
    fn recovery_commits_delivery_atomically_with_cursor_and_survives_second_restart() {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let (leased, run_id, backing_prompt_id) =
            setup_leased_turn(&mut app, "home-prompt-atomic-recovery");
        finish_turn_in_history(
            &app,
            &leased,
            &run_id,
            &backing_prompt_id,
            "Answer that must survive a crash during recovery",
        );

        // First restart: worker has no live leased agent, only durable history.
        let mut restarted_1 = ordinary_restart(app, &config);
        let projection_id = format!(
            "{}:{}:{run_id}",
            leased.backing_session_id, leased.backing_agent_id
        );
        assert_eq!(
            restarted_1
                .operational_history_store()
                .load_leased_projection_cursor(&projection_id)
                .unwrap()
                .committed_sequence,
            0
        );
        assert!(restarted_1
            .operational_history_store()
            .load_leased_projection_delivery(&leased.id)
            .unwrap()
            .is_none());

        // Recovery drain commits BOTH the cursor/history keys AND the delivery payload in one
        // SQLite transaction. Simulate a second crash/power loss before home can ack seq 1.
        let drained_1 = RemoteLeaseRuntime::new(&mut restarted_1)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, true, 0)
            .expect("first recovery drain")
            .expect("first recovery projection");
        assert_eq!(drained_1.sequence, 1);
        assert!(
            restarted_1
                .operational_history_store()
                .load_leased_projection_cursor(&projection_id)
                .unwrap()
                .committed_sequence
                > 0,
            "cursor advanced atomically"
        );
        assert!(
            restarted_1
                .operational_history_store()
                .load_leased_projection_delivery(&leased.id)
                .unwrap()
                .is_some(),
            "delivery payload persisted atomically with cursor"
        );

        let mut restarted_2 = ordinary_restart(restarted_1, &config);
        let replayed = RemoteLeaseRuntime::new(&mut restarted_2)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, true, 0)
            .expect("second restart replay succeeds")
            .expect("retained recovery delivery survives second restart");
        assert_eq!(replayed.sequence, 1);
        let RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            completions,
            ..
        } = replayed.event;
        let texts: Vec<String> = output_chunks
            .into_iter()
            .map(|c| String::from_utf8_lossy(&c.bytes).into_owned())
            .collect();
        assert_eq!(
            texts,
            vec!["Answer that must survive a crash during recovery".to_string()]
        );
        assert_eq!(completions.len(), 1);

        // Once home acknowledges seq 1, no duplicate answer or completion is emitted.
        let after_ack = RemoteLeaseRuntime::new(&mut restarted_2)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, false, 1)
            .expect("drain after ack");
        assert!(after_ack.is_none());
    }

    #[test]
    fn intermediate_successor_run_b_in_chain_a_b_c_recovers_all_output_after_restart() {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let (leased, run_a_id, backing_prompt_id) =
            setup_leased_turn(&mut app, "home-prompt-chain-abc");

        let append_output = |app: &DaemonApp, run_id: &str, text: &str| {
            let entry = SessionHistoryEntry::provider_output(
                &leased.backing_session_id,
                run_id,
                Some(&leased.backing_agent_id),
                TerminalOutputKind::ProviderOutput,
                Some(format!("msg-{backing_prompt_id}-{run_id}")),
                text,
            );
            app.operational_history_store()
                .append_transcript(
                    &entry,
                    HistoryEventTurnContext {
                        session_id: Some(leased.backing_session_id.clone()),
                        agent_id: Some(leased.backing_agent_id.clone()),
                        provider_run_id: Some(run_id.to_string()),
                        prompt_id: Some(backing_prompt_id.to_string()),
                        turn_id: Some(backing_prompt_id.to_string()),
                        ..Default::default()
                    },
                )
                .expect("append provider output");
        };

        let make_successor = |app: &DaemonApp, id: &str| -> RuntimeProviderRun {
            let base = app
                .providers
                .get_run(&run_a_id)
                .expect("run A")
                .handover_identity();
            let mut value = serde_json::to_value(&base).unwrap();
            value["id"] = serde_json::json!(id);
            serde_json::from_value(value).unwrap()
        };

        // Run A produces pre-relaunch output, then relaunches to B, which produces intermediate
        // output, then relaunches to C, which produces the final answer and settles the turn.
        append_output(&app, &run_a_id, "Part from run A");
        let run_b = make_successor(&app, "provider-run-b");
        RemoteLeaseRuntime::new(&mut app)
            .retain_leased_provider_run(&leased.id, &leased.lease_id, &run_b)
            .expect("retain run B");
        append_output(&app, "provider-run-b", "Part from run B");

        let run_c = make_successor(&app, "provider-run-c");
        RemoteLeaseRuntime::new(&mut app)
            .retain_leased_provider_run(&leased.id, &leased.lease_id, &run_c)
            .expect("retain run C");
        finish_turn_in_history(
            &app,
            &leased,
            "provider-run-c",
            &backing_prompt_id,
            "Final part from run C",
        );

        let mut restarted = ordinary_restart(app, &config);
        // Home already followed A -> B before disconnecting, so after worker restart it asks for B.
        let drained = RemoteLeaseRuntime::new(&mut restarted)
            .drain_acknowledged_leased_runtime_projection(
                &leased.id,
                "provider-run-b",
                true,
                true,
                0,
            )
            .expect("drain via intermediate run B must succeed")
            .expect("projection returned for A -> B -> C chain");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run_id,
            provider_run,
            output_chunks,
            completions,
            ..
        } = drained.event;
        assert_eq!(provider_run_id, "provider-run-c");
        assert_eq!(
            provider_run.expect("final run C attached").id(),
            "provider-run-c"
        );
        let texts: Vec<String> = output_chunks
            .into_iter()
            .map(|c| String::from_utf8_lossy(&c.bytes).into_owned())
            .collect();
        assert_eq!(
            texts,
            vec![
                "Part from run A".to_string(),
                "Part from run B".to_string(),
                "Final part from run C".to_string(),
            ]
        );
        assert_eq!(completions.len(), 1);
        assert_eq!(
            completions[0].home_prompt_id.as_deref(),
            Some("home-prompt-chain-abc")
        );
    }

    #[test]
    fn detached_successor_launch_retains_provider_run_for_post_restart_rebind() {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let (leased, run_a_id, backing_prompt_id) =
            setup_leased_turn(&mut app, "home-prompt-relaunch");

        // Launch a successor run via `start_detached_provider_launch` + `finish_detached_provider_launch`
        // (the detached/relaunch path) without calling `retain_leased_provider_run` manually.
        let started = app
            .start_detached_provider_launch(
                crate::provider::LaunchProviderRequest::new(
                    &leased.backing_session_id,
                    "managed-dev-stub",
                    "managed-dev-stub",
                    "default",
                    "default",
                )
                .with_agent_id(&leased.backing_agent_id),
                false,
            )
            .expect("start detached successor launch");
        let successor = app
            .finish_detached_provider_launch(&started, Ok(None))
            .expect("finish detached successor launch");
        let run_b_id = successor.id().to_string();
        assert_ne!(run_b_id, run_a_id);

        finish_turn_in_history(
            &app,
            &leased,
            &run_b_id,
            &backing_prompt_id,
            "Answer after detached relaunch",
        );

        let mut restarted = ordinary_restart(app, &config);
        let drained = RemoteLeaseRuntime::new(&mut restarted)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_a_id, true, true, 0)
            .expect("drain after restart via original run A must succeed")
            .expect("projection returned with retained successor provider_run");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run_id,
            provider_run,
            output_chunks,
            completions,
            ..
        } = drained.event;
        assert_eq!(provider_run_id, run_b_id);
        let attached = provider_run.expect("home successor rebind requires retained provider_run");
        assert_eq!(attached.id(), run_b_id);
        assert_eq!(attached.state(), crate::provider::ProviderRunState::Ended);
        let text: String = output_chunks
            .into_iter()
            .map(|c| String::from_utf8_lossy(&c.bytes).into_owned())
            .collect();
        assert_eq!(text, "Answer after detached relaunch");
        assert_eq!(completions.len(), 1);
    }

    #[test]
    fn waiting_notices_survive_ordinary_worker_restart_exactly_once() {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let (leased, run_id, backing_prompt_id) =
            setup_leased_turn(&mut app, "home-prompt-notices");
        let recipients = vec![leased.backing_attachment_id.clone()];

        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            Some(&run_id),
            Some(&leased.backing_agent_id),
            recipients.clone(),
            crate::history::RuntimeNoticeKind::Status,
            "Before ack notice",
        );
        let first = RemoteLeaseRuntime::new(&mut app)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, false, false, 0)
            .expect("first drain")
            .expect("first notice");
        assert_eq!(first.sequence, 1);
        RemoteLeaseRuntime::new(&mut app).acknowledge_leased_runtime_projection(&leased.id, 1);

        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            Some(&run_id),
            Some(&leased.backing_agent_id),
            recipients.clone(),
            crate::history::RuntimeNoticeKind::Status,
            "Pending turn notice",
        );
        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            Some(&run_id),
            Some(&leased.backing_agent_id),
            recipients.clone(),
            crate::history::RuntimeNoticeKind::Error,
            "Pending error notice",
        );
        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            Some(&run_id),
            Some(&leased.backing_agent_id),
            recipients.clone(),
            crate::history::RuntimeNoticeKind::Internal,
            "Internal hidden notice",
        );
        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            None,
            None,
            recipients,
            crate::history::RuntimeNoticeKind::Status,
            "Pending room notice",
        );
        finish_turn_in_history(
            &app,
            &leased,
            &run_id,
            &backing_prompt_id,
            "Answer with waiting notices",
        );

        let mut restarted_1 = ordinary_restart(app, &config);
        let recovered = RemoteLeaseRuntime::new(&mut restarted_1)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, true, 1)
            .expect("post-restart drain")
            .expect("finished turn with waiting notices returned");
        assert_eq!(recovered.sequence, 2);
        let RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            notices,
            completions,
            ..
        } = recovered.event;
        assert_eq!(output_chunks.len(), 1);
        assert_eq!(completions.len(), 1);
        assert_eq!(
            notices,
            vec![
                crate::transport::relay_peer::RelayProjectedNotice::status("Pending turn notice"),
                crate::transport::relay_peer::RelayProjectedNotice::new(
                    "Pending error notice",
                    crate::history::RuntimeNoticeKind::Error,
                ),
                crate::transport::relay_peer::RelayProjectedNotice::status("Pending room notice"),
            ]
        );

        // Second crash before home acknowledges sequence 2 must replay the same projection.
        let mut restarted_2 = ordinary_restart(restarted_1, &config);
        let replayed = RemoteLeaseRuntime::new(&mut restarted_2)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, true, 1)
            .expect("second restart replay")
            .expect("unacknowledged notices survive second restart");
        assert_eq!(replayed.sequence, 2);
        let RelayPeerEvent::LeasedRuntimeProjection {
            notices: replayed_notices,
            ..
        } = replayed.event;
        assert_eq!(replayed_notices.len(), 3);

        // Once acknowledged, neither notices nor answer repeat.
        let after_ack = RemoteLeaseRuntime::new(&mut restarted_2)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, false, 2)
            .expect("after ack drain");
        assert!(after_ack.is_none());
    }

    #[test]
    fn held_notice_after_answer_and_completion_were_acked_still_survives_ordinary_restart() {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let (leased, run_id, backing_prompt_id) =
            setup_leased_turn(&mut app, "home-prompt-post-complete-notice");
        finish_turn_in_history(
            &app,
            &leased,
            &run_id,
            &backing_prompt_id,
            "Already delivered answer",
        );
        let _ = app.complete_active_prompt(
            &leased.backing_session_id,
            &leased.backing_agent_id,
            Some(&run_id),
        );
        let first = RemoteLeaseRuntime::new(&mut app)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, false, true, 0)
            .expect("first drain")
            .expect("answer and completion");
        assert_eq!(first.sequence, 1);
        RemoteLeaseRuntime::new(&mut app).acknowledge_leased_runtime_projection(&leased.id, 1);

        // A Room notice arrives after answer & completion were acknowledged, then worker restarts.
        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            None,
            None,
            vec![leased.backing_attachment_id.clone()],
            crate::history::RuntimeNoticeKind::Status,
            "Waiting after completion",
        );

        let mut restarted = ordinary_restart(app, &config);
        let drained = RemoteLeaseRuntime::new(&mut restarted)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, false, 1)
            .expect("post-restart notice-only drain")
            .expect("held notice must survive ordinary restart");
        assert_eq!(drained.sequence, 2);
        let RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            notices,
            completions,
            ..
        } = drained.event;
        assert!(output_chunks.is_empty());
        assert!(completions.is_empty());
        assert_eq!(
            notices,
            vec![crate::transport::relay_peer::RelayProjectedNotice::status(
                "Waiting after completion",
            )]
        );
        let after_ack = RemoteLeaseRuntime::new(&mut restarted)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, true, false, 2)
            .expect("after ack drain");
        assert!(after_ack.is_none());
    }
}
