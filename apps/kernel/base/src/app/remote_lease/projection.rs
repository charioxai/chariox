// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use crate::app::provider_output;
use crate::error::DaemonError;
use crate::execution_lease::LeasedAgent;
use crate::history::SessionHistoryEntryKind;
use crate::session::{PromptCompletion, PromptQueueItem, PromptStatus, PromptSubmissionOutcome};
use crate::terminal::TerminalOutputKind;
use crate::transport::relay_peer::{
    RelayPeerEvent, RelayProjectedCompletion, RelayProjectedOutputChunk, RelayProjectedPrompt,
};

use super::projection_delivery::{
    PendingDelivery, ProjectionInputs, ProjectionMarks, ProjectionPath,
};
use super::RemoteLeaseRuntime;
mod usage;

#[cfg(test)]
mod history_tests;
#[cfg(any(test, feature = "test-support"))]
mod test_pause;

#[cfg(test)]
mod test_deferred_failure;
#[cfg(test)]
mod test_profile_revert;
#[cfg(test)]
mod test_provider_runs;
#[cfg(test)]
mod test_run_identity;

#[derive(Default)]
pub struct RemoteRuntimeProjectionOutcome {
    pub accepted: bool,
    pub completions: Vec<PromptCompletion>,
    /// The leased turn failed on the worker's provider, and why. Substitutes
    /// rerun only local turns, so the home settles it without one.
    pub failure: Option<crate::provider::TurnOutcome>,
    pub remote_dispatches: Vec<crate::app::KernelRemotePromptDispatchIntent>,
    /// The completed turn's worker still holds git observations; the caller
    /// collects them once the app lock is released.
    pub completion_harvest: Option<RemoteCompletionHarvest>,
    /// The provider's own turn about an ended background call finished cleanly on the worker.
    pub notification_ended: bool,
    /// The provider's own turn about an ended background call failed on the worker.
    pub notification_failed: Option<String>,
    /// A held run ended on the worker.
    pub held_run_ended: bool,
}

pub struct RemoteCompletionHarvest {
    pub remote_execution: crate::agent::RemoteAgentBinding,
    pub provider_run_id: String,
}

impl<'a> RemoteLeaseRuntime<'a> {
    // MP-08 / MP-10 / MP-11: native hook rows need the runtime-owned policy.
    pub fn leased_native_output_pump_target(
        &mut self,
        leased_agent_id: &str,
        provider_run_id: &str,
    ) -> Result<Option<(String, Vec<String>)>, DaemonError> {
        let Some(leased) = self.app.leased_agents.get(leased_agent_id).cloned() else {
            if self.has_retained_finished_turn_or_delivery(leased_agent_id, provider_run_id)? {
                return Ok(None);
            }
            return Err(DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.into(),
            });
        };
        if !self.app.execution_leases.contains_key(&leased.lease_id) {
            return Err(DaemonError::ExecutionLeaseNotFound {
                lease_id: leased.lease_id.clone(),
            });
        }
        let Some(run) = self.app.providers.get_run(provider_run_id).ok() else {
            return Ok(None);
        };
        if run.session_id() != leased.backing_session_id
            || run.agent_instance_id() != Some(leased.backing_agent_id.as_str())
        {
            return Err(DaemonError::LocalTransport {
                operation: "pump leased native output",
                message: "provider run is not owned by the leased agent".into(),
            });
        }
        Ok(
            crate::provider::provider_run_uses_claude_native_bridge(&run).then(|| {
                (
                    leased.backing_session_id.clone(),
                    vec![leased.backing_attachment_id.clone()],
                )
            }),
        )
    }

    pub fn drain_leased_runtime_projection(
        &mut self,
        leased_agent_id: &str,
        provider_run_id: &str,
        pump_output: bool,
    ) -> Result<Option<(String, RelayPeerEvent)>, DaemonError> {
        self.drain_leased_runtime_projection_with_recovery(
            leased_agent_id,
            provider_run_id,
            pump_output,
            false,
        )
    }

    pub fn drain_leased_runtime_projection_with_recovery(
        &mut self,
        leased_agent_id: &str,
        provider_run_id: &str,
        pump_output: bool,
        replay_settled_completion: bool,
    ) -> Result<Option<(String, RelayPeerEvent)>, DaemonError> {
        let Some(batch) = self.prepare_live_projection(
            leased_agent_id,
            provider_run_id,
            pump_output,
            replay_settled_completion,
            ProjectionPath::Pump,
        )?
        else {
            return Ok(None);
        };
        Ok(Some((batch.target, batch.event)))
    }

    pub(super) fn prepare_live_projection(
        &mut self,
        leased_agent_id: &str,
        provider_run_id: &str,
        pump_output: bool,
        replay_settled_completion: bool,
        path: ProjectionPath,
    ) -> Result<Option<super::projection_delivery::LiveProjection>, DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        if test_pause::is_paused(self.app, leased_agent_id) {
            return Ok(None);
        }
        // Home drains poll every active remote turn, including held ones, so
        // this is where a freed capacity slot is noticed.
        self.admit_leased_turns_waiting_for_capacity();
        let Some(leased_agent) = self.app.leased_agents.get(leased_agent_id).cloned() else {
            return self
                .drain_finished_leased_turn_after_restart(
                    leased_agent_id,
                    provider_run_id,
                    replay_settled_completion,
                )
                .map(|result| {
                    result.map(
                        |(target, event)| super::projection_delivery::LiveProjection {
                            target,
                            event,
                            sequence: 0,
                        },
                    )
                });
        };
        let lease = self
            .app
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
            .ok_or_else(|| DaemonError::ExecutionLeaseNotFound {
                lease_id: leased_agent.lease_id.clone(),
            })?;
        // A relaunch after a provider sign-in retains the home turn on a successor run; the home
        // still names the ended one, so answer for the run that now carries the turn.
        let requested = provider_run_id;
        let successor = self.successor_provider_run_id(&leased_agent, requested);
        // Never overwrite a frozen PendingDelivery belonging to a different run.
        if let Some(pending) = self.app.pending_leased_deliveries.get(leased_agent_id) {
            if pending.run != requested && pending.run != successor {
                return Ok(None);
            }
        }
        let input_key = if self
            .app
            .pending_projection_inputs
            .contains_key(&(leased_agent_id.to_owned(), requested.to_owned()))
        {
            (leased_agent_id.to_owned(), requested.to_owned())
        } else {
            (leased_agent_id.to_owned(), successor.clone())
        };
        let provider_run_id = if let Some(inputs) =
            self.app.pending_projection_inputs.get(&input_key)
        {
            let has_frozen_delivery = self
                .app
                .pending_leased_deliveries
                .get(leased_agent_id)
                .is_some_and(|pending| pending.run == inputs.run);
            if inputs.path != path {
                if path == ProjectionPath::Acknowledged
                    && inputs.path == ProjectionPath::Pump
                    && !has_frozen_delivery
                {
                    let run = inputs.run.clone();
                    if let Some(staged) = self.app.pending_projection_inputs.get_mut(&input_key) {
                        staged.path = ProjectionPath::Acknowledged;
                    }
                    run
                } else {
                    return Ok(None);
                }
            } else if has_frozen_delivery {
                return self.commit_pending_delivery(leased_agent_id);
            } else {
                inputs.run.clone()
            }
        } else {
            successor
        };
        let mut marks = ProjectionMarks::default();
        let provider_run_id = provider_run_id.as_str();
        let staged_other_run_during_new_home_prompt =
            self.app.pending_projection_inputs.contains_key(&input_key)
                && leased_agent
                    .active_home_prompt_id
                    .as_deref()
                    .is_some_and(|home_prompt_id| {
                        self.active_home_prompt_run(&leased_agent, home_prompt_id)
                            .is_some_and(|run| {
                                run != provider_run_id
                                    && self.successor_provider_run_id(&leased_agent, &run)
                                        != provider_run_id
                            })
                    });
        let active_home_prompt_id = (!staged_other_run_during_new_home_prompt)
            .then(|| leased_agent.active_home_prompt_id.clone())
            .flatten();
        let home_prompt_id = active_home_prompt_id.clone().or_else(|| {
            replay_settled_completion
                .then_some(())
                .and(leased_agent.replayable_completion.as_ref())
                .filter(|completion| completion.provider_run_id == provider_run_id)
                .and_then(|completion| completion.home_prompt_id.clone())
        });
        let home_prompt_started_at_ms = active_home_prompt_id
            .as_ref()
            .and_then(|_| leased_agent.active_home_prompt_started_at_ms);
        let home_prompt_promoted_at_ms = active_home_prompt_id
            .as_ref()
            .and_then(|_| leased_agent.active_home_prompt_promoted_at_ms);
        let mut settled_quiet = false;
        let mut delivery = self.projection_delivery(leased_agent_id)?.clone();
        if !self.app.pending_projection_inputs.contains_key(&input_key) {
            let output = if pump_output {
                provider_output::pump_terminal_output_for_attachment(
                    self.app,
                    &leased_agent.backing_session_id,
                    &leased_agent.backing_attachment_id,
                )?
            } else {
                Vec::new()
            };
            self.app.pending_projection_inputs.insert(
                input_key.clone(),
                ProjectionInputs {
                    path,
                    run: provider_run_id.to_owned(),
                    output,
                    ends: None,
                    output_drained: false,
                    notices: None,
                },
            );
        }
        if pump_output {
            settled_quiet =
                self.settle_quiet_leased_prompt_if_needed(&leased_agent, provider_run_id)?;
        }
        // How far the turn is comes first and its output second: the worker writes the answer before
        // the end of its turn, so an end seen here never leaves behind an answer that would then
        // land in the next turn.
        let workflow_backing_prompt_id = self
            .app
            .leased_workflow_turns
            .values()
            .find(|binding| {
                binding.leased_agent_id == leased_agent.id
                    && binding.provider_run_id == provider_run_id
                    && home_prompt_id.as_deref() == Some(binding.home_prompt_id.as_str())
            })
            .map(|binding| binding.backing_prompt_id.clone());
        // Ordinary leased turns also have different home and worker prompt IDs.
        let receipt_backing_prompt_id = home_prompt_id.as_deref().and_then(|home| {
            self.app
                .worker_prompt_receipts
                .get(&leased_agent.id, home)
                .filter(|record| {
                    if record.receipt.execution_lease_id != leased_agent.lease_id {
                        return false;
                    }
                    if record.receipt.worker_provider_run_id.as_deref() == Some(provider_run_id) {
                        return true;
                    }
                    // Admission retains the original run even when a successor completes the same
                    // home turn and backing prompt. Which of them the home asked about does not
                    // matter: it names the original until it has seen the successor.
                    let Some(admitted_run_id) = record.receipt.worker_provider_run_id.as_deref()
                    else {
                        return false;
                    };
                    if record.receipt.phase
                        != crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Accepted
                    {
                        return false;
                    }
                    let owns_run = |id: &str| {
                        self.app.providers.get_run(id).ok().filter(|run| {
                            run.session_id() == leased_agent.backing_session_id
                                && run.agent_instance_id()
                                    == Some(leased_agent.backing_agent_id.as_str())
                        })
                    };
                    owns_run(admitted_run_id)
                        .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Ended)
                        && owns_run(provider_run_id).is_some()
                })
                .and_then(|record| record.backing_prompt_id.clone())
        });
        let termination_prompt_id = receipt_backing_prompt_id
            .as_deref()
            .or(workflow_backing_prompt_id.as_deref())
            .or(home_prompt_id.as_deref());
        let completed_turn = self
            .app
            .completed_git_turn_snapshot_store()
            .latest_projection_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .filter(|turn| {
                turn.provider_run_id == provider_run_id
                    && termination_prompt_id.is_none_or(|prompt_id| turn.prompt_id == prompt_id)
            });
        let settlement_recorded = completed_turn.is_some();
        let provider_termination = completed_turn
            .as_ref()
            .and_then(|turn| turn.provider_termination.clone());
        let failure = completed_turn
            .as_ref()
            .and_then(|turn| turn.outcome.as_ref())
            .filter(|outcome| outcome.is_error())
            .cloned();
        let notifications = termination_prompt_id
            .map(|backing_prompt| {
                self.app
                    .durable_state_store()
                    .provider_background_notifications(provider_run_id, backing_prompt)
            })
            .transpose()?;
        let inputs = self
            .app
            .pending_projection_inputs
            .get_mut(&input_key)
            .expect("retained terminal reads");
        if inputs.ends.is_none() {
            inputs.ends = Some(self.app.terminal.drain_completion_records(
                &leased_agent.backing_session_id,
                &leased_agent.backing_attachment_id,
            ));
        }
        let mut drained_completions = inputs
            .ends
            .clone()
            .expect("drained ends")
            .into_iter()
            .filter(|record| record.provider_run_id == provider_run_id)
            .filter(|record| {
                record.message_id.starts_with(
                    crate::transport::relay_peer::LEASED_NOTIFICATION_COMPLETION_PREFIX,
                ) || (home_prompt_started_at_ms
                    .is_none_or(|started_at_ms| record.completed_at_ms >= started_at_ms)
                    && home_prompt_promoted_at_ms
                        .is_none_or(|promoted_at_ms| record.completed_at_ms > promoted_at_ms))
            })
            .map(|record| {
                let is_notification = record.message_id.starts_with(
                    crate::transport::relay_peer::LEASED_NOTIFICATION_COMPLETION_PREFIX,
                );
                let is_notification_failure = record.message_id.starts_with(
                    crate::transport::relay_peer::LEASED_NOTIFICATION_FAILED_COMPLETION_PREFIX,
                );
                let completion_failure = if is_notification_failure {
                    failure.clone().or_else(|| {
                        Some(crate::provider::TurnOutcome {
                            kind: crate::provider::TurnOutcomeKind::Other,
                            reason: "The worker's background follow-up turn failed".to_string(),
                            retryable: false,
                            answered_in_turn: None,
                        })
                    })
                } else if !is_notification {
                    failure.clone()
                } else {
                    None
                };
                RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    failure: completion_failure,
                    message_id: record.message_id,
                    completed_at_ms: record.completed_at_ms,
                    home_prompt_id: (!is_notification)
                        .then(|| active_home_prompt_id.clone())
                        .flatten(),
                    provider_termination: (!is_notification || is_notification_failure)
                        .then(|| provider_termination.clone())
                        .flatten(),
                }
            })
            .collect::<Vec<_>>();
        drained_completions.retain(|completion| {
            let completion_key = leased_provider_run_completion_key(
                &leased_agent,
                provider_run_id,
                &completion.message_id,
            );
            !leased_agent
                .projected_completion_keys
                .iter()
                .any(|key| key == &completion_key)
        });
        // Notification-end records belong to a held background task rather than any active prompt:
        // keep them separate so prompt-completion deferral, replay, and active-prompt settlement
        // never swallow them or settle a newer home prompt.
        let (notification_completions, mut completions): (Vec<_>, Vec<_>) = drained_completions
            .into_iter()
            .partition(RelayProjectedCompletion::is_notification_end);
        let backing_active_prompt = self.app.prompt_owner_active_prompt_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        )?;
        let mut provider_run = self.app.providers.get_run(provider_run_id).ok();
        #[cfg(any(test, feature = "test-support"))]
        test_pause::between_reads(self.app);
        let inputs = self
            .app
            .pending_projection_inputs
            .get_mut(&input_key)
            .expect("retained terminal reads");
        if !inputs.output_drained {
            inputs.output.extend(self.app.terminal.drain_output_records(
                &leased_agent.backing_session_id,
                &leased_agent.backing_attachment_id,
            ));
            inputs.output_drained = true;
        }
        let mut output_chunks = inputs
            .output
            .clone()
            .into_iter()
            .filter(|record| {
                record.provider_run_id == provider_run_id
                    && record.kind != TerminalOutputKind::PromptEcho
            })
            .filter_map(|mut record| delivery.keep_unsent_rows(&mut record).then_some(record))
            .map(|record| RelayProjectedOutputChunk {
                kind: record.kind,
                merge_key: record.merge_key,
                bytes: record.bytes,
            })
            .collect::<Vec<_>>();
        let projection_id = format!(
            "{}:{}:{provider_run_id}",
            leased_agent.backing_session_id, leased_agent.backing_agent_id,
        );
        let history_store = self.app.operational_history_store();
        let mut history_cursor = history_store.load_leased_projection_cursor(&projection_id)?;
        let initial_history_cursor = history_cursor.clone();
        let session = self
            .app
            .sessions
            .get_session(&leased_agent.backing_session_id)?;
        self.app.ensure_session_history_imported(&session)?;
        let history_events = history_store.load_leased_projection_history(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            provider_run_id,
            history_cursor.committed_sequence,
        )?;
        let mut pending_keys = leased_agent
            .projected_output_history_keys
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        let mut history_keys = Vec::new();
        let mut tool_states = std::collections::BTreeMap::new();
        let mut projected_output_stream_keys = std::collections::BTreeSet::new();
        let mut deduplicated_chunks = Vec::with_capacity(output_chunks.len());
        for chunk in output_chunks.drain(..) {
            let snapshot_key =
                leased_provider_run_history_chunk_key(&leased_agent, provider_run_id, &chunk);
            if chunk.kind == TerminalOutputKind::ProviderTool {
                let identity = crate::history::leased_projection::tool_identity(
                    &chunk.merge_key,
                    &chunk.bytes,
                );
                let stream_key = leased_tool_stream_key(&leased_agent, provider_run_id, &identity);
                let tool = match tool_states.entry(stream_key.clone()) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(crate::history::leased_projection::ProjectedToolState {
                            state: history_store.load_leased_tool_state(&stream_key)?,
                            stream_key,
                            session_id: leased_agent.backing_session_id.clone(),
                            agent_id: leased_agent.backing_agent_id.clone(),
                            provider_run_id: provider_run_id.to_string(),
                            identity,
                        })
                    }
                };
                if pending_keys.contains(&snapshot_key)
                    || history_store.leased_projection_key_exists(&snapshot_key)?
                    || !tool
                        .state
                        .record(snapshot_key, &chunk.bytes, tool.identity.is_some())
                {
                    continue;
                }
            }
            if chunk.kind == TerminalOutputKind::ProviderOutput {
                let stream_key =
                    leased_provider_run_stream_key(&leased_agent, provider_run_id, &chunk);
                if projected_output_stream_keys.insert(stream_key.clone())
                    && !history_store.leased_projection_key_exists(&stream_key)?
                {
                    pending_keys.insert(stream_key);
                }
            }
            deduplicated_chunks.push(chunk);
        }
        output_chunks = deduplicated_chunks;
        let mut latest_output_history_completion_key = None;
        let mut history_entries = Vec::new();
        for (committed_sequence, event) in history_events {
            history_cursor.committed_sequence = committed_sequence;
            let Some(entry) = event.to_session_history_entry() else {
                continue;
            };
            if entry.is_external_provider_observed() {
                continue;
            }
            if entry.provider_run_id.as_deref() == Some(provider_run_id)
                && entry.kind != SessionHistoryEntryKind::UserPrompt
            {
                let kind = match entry.kind {
                    SessionHistoryEntryKind::ProviderOutput => {
                        Some(TerminalOutputKind::ProviderOutput)
                    }
                    SessionHistoryEntryKind::ProviderTool => Some(TerminalOutputKind::ProviderTool),
                    _ => None,
                };
                if let Some(kind) = kind {
                    let chunk = RelayProjectedOutputChunk {
                        kind,
                        merge_key: entry.merge_key.clone(),
                        bytes: entry.text.as_bytes().to_vec(),
                    };
                    if chunk.kind == TerminalOutputKind::ProviderTool {
                        // Retire pending tool state by identity, even when the
                        // terminal carried a delta and history a full snapshot.
                        let identity = crate::history::leased_projection::tool_identity(
                            &chunk.merge_key,
                            &chunk.bytes,
                        );
                        let stream_key =
                            leased_tool_stream_key(&leased_agent, provider_run_id, &identity);
                        if !tool_states.contains_key(&stream_key) {
                            tool_states.insert(
                                stream_key.clone(),
                                crate::history::leased_projection::ProjectedToolState {
                                    state: history_store.load_leased_tool_state(&stream_key)?,
                                    stream_key,
                                    session_id: leased_agent.backing_session_id.clone(),
                                    agent_id: leased_agent.backing_agent_id.clone(),
                                    provider_run_id: provider_run_id.to_string(),
                                    identity,
                                },
                            );
                        }
                        continue;
                    }
                    let snapshot_key = leased_provider_run_history_chunk_key(
                        &leased_agent,
                        provider_run_id,
                        &chunk,
                    );
                    let stream_key =
                        leased_provider_run_stream_key(&leased_agent, provider_run_id, &chunk);
                    let stream_projected = pending_keys.contains(&stream_key)
                        || projected_output_stream_keys.contains(&stream_key)
                        || history_store.leased_projection_key_exists(&stream_key)?;
                    let already_projected = pending_keys.contains(&snapshot_key)
                        || stream_projected
                        || history_store.leased_projection_key_exists(&snapshot_key)?;
                    if chunk.kind == TerminalOutputKind::ProviderOutput && !already_projected {
                        projected_output_stream_keys.insert(stream_key.clone());
                        latest_output_history_completion_key = Some(snapshot_key.clone());
                        output_chunks.push(chunk);
                        delivery.row_sent_from_history(event.sequence);
                    }
                    history_keys.push(crate::history::leased_projection::ProjectedHistoryKeys {
                        event_id: event.event_id,
                        stream_key: (!already_projected || stream_projected).then_some(stream_key),
                        snapshot_key,
                    });
                }
            }
            history_entries.push((event.sequence, entry));
        }
        if output_chunks
            .iter()
            .any(|chunk| chunk.kind == TerminalOutputKind::ProviderOutput)
        {
            history_cursor.output_prompt_key =
                Some(leased_home_prompt_projection_key(&leased_agent));
        }
        let mut notices = Vec::new();
        let mut projected_notice_sequences = Vec::new();
        let mut batch_notice_sequences = std::collections::BTreeSet::new();
        let notice_floor = delivery.notice_floor_committed_sequence();
        let history_notices = history_store.load_leased_projection_notices(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            notice_floor,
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
                    .is_none_or(|agent_id| agent_id == leased_agent.backing_agent_id)
                || !entry
                    .provider_run_id
                    .as_deref()
                    .is_none_or(|record_provider_run_id| record_provider_run_id == provider_run_id)
            {
                continue;
            }
            if delivery.is_notice_projected(event.sequence)
                || !batch_notice_sequences.insert(event.sequence)
            {
                continue;
            }
            projected_notice_sequences.push(event.sequence);
            notices.push(crate::transport::relay_peer::RelayProjectedNotice::new(
                entry.text,
                notice_kind,
            ));
        }
        let inputs = self
            .app
            .pending_projection_inputs
            .get_mut(&input_key)
            .expect("retained terminal reads");
        if inputs.notices.is_none() {
            inputs.notices = Some(self.app.terminal.drain_notice_records_with_sequences(
                &leased_agent.backing_session_id,
                &leased_agent.backing_attachment_id,
            ));
        }
        for (history_sequence, record) in inputs
            .notices
            .clone()
            .expect("drained notices")
            .into_iter()
            // The leased agents of one Room share a backing session, so each one's attachment
            // gets the notices of all of them.
            .filter(|(_, record)| record.notice_kind != crate::history::RuntimeNoticeKind::Internal)
            .filter(|(_, record)| {
                record
                    .agent_id
                    .as_deref()
                    .is_none_or(|agent_id| agent_id == leased_agent.backing_agent_id)
            })
            .filter(|(_, record)| {
                record
                    .provider_run_id
                    .as_deref()
                    .is_none_or(|record_provider_run_id| record_provider_run_id == provider_run_id)
            })
        {
            if let Some(sequence) = history_sequence {
                if delivery.is_notice_projected(sequence)
                    || !batch_notice_sequences.insert(sequence)
                {
                    continue;
                }
                projected_notice_sequences.push(sequence);
            }
            notices.push(crate::transport::relay_peer::RelayProjectedNotice::new(
                record.message,
                record.notice_kind,
            ));
        }
        let mut prompts = Vec::new();
        let mut latest_home_origin_prompt_key = history_cursor.latest_home_prompt_key.clone();
        {
            for (sequence, entry) in history_entries.into_iter().filter(|(_, entry)| {
                entry.kind == SessionHistoryEntryKind::UserPrompt
                    && !entry.is_external_provider_observed()
            }) {
                let prompt_history_key = format!(
                    "history:{}:{}:{}",
                    entry
                        .source_attachment_id
                        .as_deref()
                        .unwrap_or(&leased_agent.backing_attachment_id),
                    entry.timestamp_ms,
                    stable_prompt_hash(&entry.text)
                );
                if (home_prompt_id.is_some()
                    && backing_active_prompt
                        .as_ref()
                        .is_some_and(|prompt| prompt.prompt() == entry.text))
                    || entry
                        .source_attachment_id
                        .as_deref()
                        .is_none_or(|source_attachment_id| {
                            source_attachment_id == leased_agent.backing_attachment_id
                        })
                {
                    if sequence > history_cursor.latest_home_prompt_sequence {
                        latest_home_origin_prompt_key = Some(prompt_history_key);
                        history_cursor.latest_home_prompt_sequence = sequence;
                    }
                    continue;
                }
                let native_prompt_id = entry
                    .merge_key
                    .as_deref()
                    .and_then(|key| key.strip_prefix("prompt:"))
                    .filter(|id| !id.is_empty())
                    .unwrap_or(&prompt_history_key)
                    .to_string();
                if !leased_agent
                    .projected_prompt_ids
                    .iter()
                    .any(|id| id == &native_prompt_id)
                {
                    prompts.push(RelayProjectedPrompt {
                        prompt_id: native_prompt_id,
                        text: entry.text,
                    });
                }
            }
        }
        if let Some(prompt) = backing_active_prompt.as_ref() {
            if home_prompt_id.is_none()
                && prompt.source_attachment_id() != leased_agent.backing_attachment_id
                && !leased_agent
                    .projected_prompt_ids
                    .iter()
                    .any(|id| id == prompt.id())
                && !prompts
                    .iter()
                    .any(|projected| projected.prompt_id == prompt.id())
            {
                prompts.push(RelayProjectedPrompt {
                    prompt_id: prompt.id().to_string(),
                    text: prompt.prompt().to_string(),
                });
            }
        }
        let backing_prompt_active = backing_active_prompt.is_some();
        let completion_waits_for_runtime_tools = backing_active_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.status() != PromptStatus::Cancelling)
            && self
                .app
                .runtime_tool_call_activity
                .active_count(provider_run_id)
                > 0;
        let backing_active_prompt_id = backing_active_prompt
            .as_ref()
            .map(|prompt| prompt.id().to_string());
        let current_batch_has_provider_output = output_chunks
            .iter()
            .any(|chunk| chunk.kind == TerminalOutputKind::ProviderOutput);
        let provider_run_projection = provider_run
            .as_ref()
            .map(|run| (run.id().to_string(), run.state()));
        let provider_run_changed = provider_run_projection.is_some()
            && leased_agent.projected_provider_run != provider_run_projection;
        let requires_explicit_completion = leased_provider_requires_explicit_completion(
            &leased_agent.provider,
            provider_run.as_ref(),
        );
        // For explicit-completion providers, message/item completion is not turn
        // completion. Codex can finish a commentary message before running a tool,
        // and Claude can likewise finish intermediate native items. Only the
        // provider-owned prompt transition may release the home turn.
        let completion_waits_for_native_prompt_settlement = requires_explicit_completion;
        let unprojected_replay_for_turn =
            leased_agent
                .replayable_completion
                .as_ref()
                .is_some_and(|replay| {
                    replay.provider_run_id == provider_run_id
                        && replay.home_prompt_id == home_prompt_id
                        && !leased_agent.projected_completion_keys.iter().any(|key| {
                            key == &leased_provider_run_completion_key(
                                &leased_agent,
                                provider_run_id,
                                &replay.message_id,
                            )
                        })
                });
        if (completion_waits_for_native_prompt_settlement || unprojected_replay_for_turn)
            && !backing_prompt_active
            && leased_agent
                .replayable_completion
                .as_ref()
                .is_some_and(|replay| {
                    replay.provider_run_id == provider_run_id
                        && replay.home_prompt_id == home_prompt_id
                })
        {
            // Prompt-state settlement also emits a generic prompt completion
            // record. Prefer the provider message identity retained while the
            // explicit turn was active; it is the stable replay identity shared
            // with the home kernel.
            completions.retain(|completion| !completion.message_id.starts_with("prompt-complete:"));
        }
        let provider_run_ended = provider_run
            .as_ref()
            .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Ended);
        let provider_run_failed = provider_run
            .as_ref()
            .and_then(|run| run.terminal_diagnostic())
            .is_some_and(|diagnostic| !diagnostic.trim().is_empty());
        // A message whose program never started has no settled turn to take the failure from.
        let failure_without_turn = provider_run
            .as_ref()
            .filter(|_| provider_run_failed && home_prompt_id.is_some() && !settlement_recorded)
            .and_then(|run| {
                run.terminal_diagnostic().map(|diagnostic| {
                    crate::provider::TurnOutcome::classify(run.adapter_key(), diagnostic)
                })
            })
            .filter(crate::provider::TurnOutcome::is_error);
        let provider_run_has_projected_output = current_batch_has_provider_output
            || latest_output_history_completion_key.is_some()
            || history_cursor.output_prompt_key.as_deref()
                == Some(leased_home_prompt_projection_key(&leased_agent).as_str());
        let completion_already_projected = leased_agent
            .replayable_completion
            .as_ref()
            .filter(|replay| {
                replay.provider_run_id == provider_run_id
                    && (replay.home_prompt_id == home_prompt_id
                        // After the scoped turn is retired, its replay still
                        // suppresses synthetic completions from old history.
                        || (home_prompt_id.is_none() && !backing_prompt_active))
            })
            .is_some_and(|replay| {
                let completion_key = leased_provider_run_completion_key(
                    &leased_agent,
                    provider_run_id,
                    &replay.message_id,
                );
                leased_agent
                    .projected_completion_keys
                    .iter()
                    .any(|key| key == &completion_key)
            });
        let replay_has_settlement = leased_agent
            .replayable_completion
            .as_ref()
            .filter(|replay| {
                replay.provider_run_id == provider_run_id && replay.home_prompt_id == home_prompt_id
            })
            .is_some_and(|replay| {
                replay.failure.is_some() || replay.provider_termination.is_some()
            });
        // Removing a prompt and publishing its outcome are separate writes.
        // A home turn waits for that outcome; a committed replay survives restart.
        let completion_waits_for_settlement = home_prompt_id.is_some()
            && !backing_prompt_active
            && !settlement_recorded
            && !completion_already_projected
            && !replay_has_settlement
            && !provider_run_failed;
        let native_prompt_has_settled =
            completion_waits_for_native_prompt_settlement && !backing_prompt_active;
        let mut deferred_explicit_completion = false;
        let completion_waits_for_output = !completions.is_empty()
            && requires_explicit_completion
            && !native_prompt_has_settled
            && !current_batch_has_provider_output
            && !provider_run_has_projected_output
            && !provider_run_failed;
        let completion_waits_for_native_stop = !completions.is_empty()
            && completion_waits_for_native_prompt_settlement
            && backing_prompt_active
            && !provider_run_failed;
        if completion_waits_for_output
            || completion_waits_for_native_stop
            || ((completion_waits_for_runtime_tools || completion_waits_for_settlement)
                && !completions.is_empty())
        {
            if let Some(completion) = completions.last() {
                marks.replay = Some(crate::execution_lease::LeasedCompletionReplay {
                    failure: completion.failure.clone(),
                    provider_run_id: provider_run_id.to_string(),
                    message_id: completion.message_id.clone(),
                    completed_at_ms: completion.completed_at_ms,
                    home_prompt_id: completion.home_prompt_id.clone(),
                    provider_termination: completion.provider_termination.clone(),
                });
            }
            completions.clear();
            deferred_explicit_completion = true;
        }
        let explicit_completion_waiting_for_output = requires_explicit_completion
            && !provider_run_failed
            && !native_prompt_has_settled
            && !current_batch_has_provider_output
            && !provider_run_has_projected_output
            && (deferred_explicit_completion
                || leased_agent
                    .replayable_completion
                    .as_ref()
                    .is_some_and(|replay| {
                        replay.provider_run_id == provider_run_id
                            && replay.home_prompt_id == home_prompt_id
                    }));
        let explicit_completion_waiting_for_prompt_settlement =
            completion_waits_for_native_prompt_settlement
                && backing_prompt_active
                && !provider_run_failed
                && leased_agent
                    .replayable_completion
                    .as_ref()
                    .is_some_and(|replay| {
                        replay.provider_run_id == provider_run_id
                            && replay.home_prompt_id == home_prompt_id
                    });
        let explicit_completion_waiting = explicit_completion_waiting_for_output
            || explicit_completion_waiting_for_prompt_settlement
            || completion_waits_for_settlement;
        if completions.is_empty()
            && !completion_waits_for_runtime_tools
            && (requires_explicit_completion || unprojected_replay_for_turn)
            && !explicit_completion_waiting_for_prompt_settlement
            && !completion_waits_for_settlement
            && (native_prompt_has_settled
                || current_batch_has_provider_output
                || provider_run_has_projected_output
                || unprojected_replay_for_turn)
        {
            if let Some(replay) = leased_agent
                .replayable_completion
                .as_ref()
                .filter(|replay| {
                    replay.provider_run_id == provider_run_id
                        && replay.home_prompt_id == home_prompt_id
                })
            {
                let completion_key = leased_provider_run_completion_key(
                    &leased_agent,
                    provider_run_id,
                    &replay.message_id,
                );
                if !leased_agent
                    .projected_completion_keys
                    .iter()
                    .any(|key| key == &completion_key)
                {
                    // The cached message identity can predate a failed native turn.
                    // Keep the current scoped termination when replaying its completion.
                    completions.push(RelayProjectedCompletion {
                        model_usage: Vec::new(),
                        background_notifications: Vec::new(),
                        failure: failure.clone().or_else(|| replay.failure.clone()),
                        message_id: replay.message_id.clone(),
                        completed_at_ms: replay.completed_at_ms,
                        home_prompt_id: replay.home_prompt_id.clone(),
                        provider_termination: provider_termination
                            .clone()
                            .or_else(|| replay.provider_termination.clone()),
                    });
                }
            }
        }
        // A worker can settle between drains after its output has already reached
        // home. Recover the matching prompt's completion even when this drain
        // neither settled the prompt nor received a terminal completion record.
        let settled_home_turn = completed_turn.as_ref().filter(|_| {
            active_home_prompt_id.is_some()
                && !requires_explicit_completion
                && !completion_already_projected
        });
        if completions.is_empty()
            && !completion_waits_for_runtime_tools
            && !backing_prompt_active
            && !explicit_completion_waiting
            && !((requires_explicit_completion || provider_run_failed || provider_run_ended)
                && completion_already_projected)
            && (settled_home_turn.is_some()
                || settled_quiet
                || (requires_explicit_completion && provider_run_has_projected_output)
                || provider_run_ended
                || provider_run_failed)
        {
            let (message_id, completed_at_ms) = if let Some(turn) = settled_home_turn {
                (
                    format!("prompt-complete:{}", turn.prompt_id),
                    turn.completed_at_ms,
                )
            } else {
                (
                    leased_synthetic_completion_message_id(
                        &leased_agent,
                        provider_run_id,
                        backing_active_prompt_id.as_deref(),
                        latest_home_origin_prompt_key.as_deref(),
                        latest_output_history_completion_key.as_deref(),
                        &output_chunks,
                    ),
                    crate::session::unix_epoch_ms(),
                )
            };
            let completion_key =
                leased_provider_run_completion_key(&leased_agent, provider_run_id, &message_id);
            if !leased_agent
                .projected_completion_keys
                .iter()
                .any(|key| key == &completion_key)
            {
                completions.push(RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    failure: failure.clone().or(failure_without_turn),
                    message_id,
                    completed_at_ms,
                    home_prompt_id: home_prompt_id.clone(),
                    provider_termination: provider_termination.clone(),
                });
            }
        }
        if !completions.is_empty() {
            if backing_prompt_active {
                let _ = self.app.complete_active_prompt(
                    &leased_agent.backing_session_id,
                    &leased_agent.backing_agent_id,
                    Some(provider_run_id),
                )?;
            }
            let completion_keys = completions
                .iter()
                .map(|completion| {
                    leased_provider_run_completion_key(
                        &leased_agent,
                        provider_run_id,
                        &completion.message_id,
                    )
                })
                .collect::<Vec<_>>();
            for key in completion_keys {
                delivery.note_projected_completion(&key);
                marks.ends.push(key);
            }
            marks.completed = Some((provider_run_id.to_owned(), home_prompt_id.clone()));
            if let Some(completion) = completions.last() {
                let preserve_home_replay = active_home_prompt_id.is_none()
                    && leased_agent
                        .replayable_completion
                        .as_ref()
                        .is_some_and(|replay| {
                            replay.provider_run_id == provider_run_id
                                && replay.home_prompt_id.is_some()
                        });
                if !preserve_home_replay {
                    marks.replay = Some(crate::execution_lease::LeasedCompletionReplay {
                        failure: completion.failure.clone(),
                        provider_run_id: provider_run_id.to_string(),
                        message_id: completion.message_id.clone(),
                        completed_at_ms: completion.completed_at_ms,
                        home_prompt_id: completion.home_prompt_id.clone(),
                        provider_termination: completion.provider_termination.clone(),
                    });
                }
            }
        }
        marks.prompts = prompts.iter().map(|p| p.prompt_id.clone()).collect();
        if replay_settled_completion
            && completions.is_empty()
            && !backing_prompt_active
            && !explicit_completion_waiting
        {
            if let Some(replay) = leased_agent
                .replayable_completion
                .as_ref()
                .filter(|replay| {
                    replay.provider_run_id == provider_run_id
                        && replay.home_prompt_id == home_prompt_id
                })
            {
                completions.push(RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    failure: failure.clone().or_else(|| replay.failure.clone()),
                    message_id: replay.message_id.clone(),
                    completed_at_ms: replay.completed_at_ms,
                    home_prompt_id: replay.home_prompt_id.clone(),
                    provider_termination: provider_termination
                        .clone()
                        .or_else(|| replay.provider_termination.clone()),
                });
            }
        }
        if !notification_completions.is_empty() {
            let notification_keys = notification_completions
                .iter()
                .map(|completion| {
                    leased_provider_run_completion_key(
                        &leased_agent,
                        provider_run_id,
                        &completion.message_id,
                    )
                })
                .collect::<Vec<_>>();
            marks.ends.extend(notification_keys);
            completions.extend(notification_completions);
        }
        if !completions.is_empty() {
            // Run snapshots can outlive the prompt that produced their usage.
            // Resolve the admitted worker prompt before reading its counters.
            let worker_prompt = receipt_backing_prompt_id
                .as_deref()
                .or(workflow_backing_prompt_id.as_deref());
            if let Some(worker_prompt) = worker_prompt {
                let model_usage = history_store
                    .turn_model_usage(
                        &leased_agent.backing_session_id,
                        &leased_agent.backing_agent_id,
                        worker_prompt,
                        provider_run_id,
                    )
                    .unwrap_or_else(|error| {
                        tracing::warn!(%error, "could not read leased model usage");
                        Vec::new()
                    });
                if let Some(completion) = completions.iter_mut().find(|completion| {
                    !completion.is_notification_end()
                        && completion.home_prompt_id.as_deref() == home_prompt_id.as_deref()
                }) {
                    completion.model_usage = model_usage;
                }
            }
        }
        history_cursor.latest_home_prompt_key = latest_home_origin_prompt_key;
        let progress = (history_cursor != initial_history_cursor
            || !pending_keys.is_empty()
            || !history_keys.is_empty()
            || !tool_states.is_empty())
        .then(|| super::projection_delivery::ProjectionProgress {
            projection_id,
            cursor: history_cursor,
            pending_keys: pending_keys.into_iter().collect(),
            history_keys,
            tool_states: tool_states.into_values().collect(),
        });
        // The worker knows the admitted home/backing pair; the home must never
        // infer assessment identity from where a delayed chunk lands in history.
        if let Some(home) = home_prompt_id.as_deref() {
            let worker_key = receipt_backing_prompt_id
                .as_deref()
                .or(workflow_backing_prompt_id.as_deref())
                .map(|id| format!("completion-assessment:{id}"));
            let home_key = format!("completion-assessment:home:{home}");
            output_chunks.retain_mut(|chunk| {
                if !chunk
                    .merge_key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("completion-assessment:"))
                {
                    return true;
                }
                if chunk.merge_key != worker_key {
                    return false;
                }
                chunk.merge_key = Some(home_key.clone());
                true
            });
            for completion in &mut completions {
                if Some(completion.message_id.as_str()) == worker_key.as_deref() {
                    completion.message_id.clone_from(&home_key);
                }
            }
        }
        if let Some(notifications) = notifications {
            for completion in &mut completions {
                if !completion.is_notification_end() && completion.home_prompt_id == home_prompt_id
                {
                    completion
                        .background_notifications
                        .clone_from(&notifications);
                }
            }
        }
        if output_chunks.is_empty()
            && notices.is_empty()
            && completions.is_empty()
            && prompts.is_empty()
            && !provider_run_changed
            && !(replay_settled_completion && provider_run.is_some())
        {
            return self.save_live_projection(
                leased_agent_id,
                requested,
                path,
                PendingDelivery {
                    run: provider_run_id.to_owned(),
                    progress,
                    delivery,
                    marks,
                    outbound: None,
                },
            );
        }
        if provider_run_changed {
            marks.provider = provider_run_projection;
        }
        // MP-08 / MP-10: resolve every projected counter snapshot from the exact
        // worker prompt, including output-only workflow settlement and replay.
        if let Some(run) = provider_run.as_mut() {
            if let Err(error) = self.bind_worker_turn_usage(
                &leased_agent,
                provider_run_id,
                &completions,
                receipt_backing_prompt_id
                    .as_deref()
                    .or(workflow_backing_prompt_id.as_deref()),
                backing_active_prompt.as_ref().map(|prompt| prompt.id()),
                run,
            ) {
                // An unavailable accounting read must not discard their batch,
                // nor let an unverified run snapshot donate earlier counters.
                run.set_pending_turn_accounting_prompt(home_prompt_id.clone());
                run.set_turn_accounting_model(None);
                let mut usage = run.usage();
                usage.turn_accounting = None;
                usage.accounting = None;
                run.set_usage(usage);
                tracing::warn!(%error, provider_run_id, "could not read leased turn accounting");
                notices.push(crate::transport::relay_peer::RelayProjectedNotice::status(
                    format!("Leased turn accounting is unavailable: {error}"),
                ));
            }
        }
        for sequence in projected_notice_sequences {
            delivery.note_projected_notice(sequence);
        }
        let outbound = super::projection_delivery::LiveProjection {
            target: lease.home_kernel_id,
            sequence: 0,
            event: RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: lease.home_session_id,
                home_agent_id: lease.home_agent_id,
                provider_run_id: provider_run_id.to_string(),
                provider_run,
                prompts,
                output_chunks,
                notices,
                completions,
            },
        };
        self.save_live_projection(
            leased_agent_id,
            requested,
            path,
            PendingDelivery {
                run: provider_run_id.to_owned(),
                progress,
                delivery,
                marks,
                outbound: Some(outbound),
            },
        )
    }

    fn settle_quiet_leased_prompt_if_needed(
        &mut self,
        leased_agent: &LeasedAgent,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        if self.leased_turn_is_waiting_for_capacity(&leased_agent.id) {
            return Ok(false);
        }
        let provider_run = self.app.providers.get_run(provider_run_id).ok();
        if leased_provider_requires_explicit_completion(
            &leased_agent.provider,
            provider_run.as_ref(),
        ) {
            return Ok(false);
        }
        let Some(active_prompt) = self.app.prompt_owner_active_prompt_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        )?
        else {
            return Ok(false);
        };
        if active_prompt.workflow_run_id().is_some() {
            return Ok(false);
        }
        // A leased output poll must not complete the prompt underneath an
        // authenticated runtime tool still executing on this worker.
        if active_prompt.status() != PromptStatus::Cancelling
            && self
                .app
                .runtime_tool_call_activity
                .active_count(provider_run_id)
                > 0
        {
            return Ok(false);
        }
        if !crate::transport::flow_control::prompt_output_quiet_after_response(
            self.app,
            provider_run_id,
            std::time::Duration::from_millis(50),
        ) {
            return Ok(false);
        }
        let _ = self.app.complete_active_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            Some(provider_run_id),
        )?;
        Ok(true)
    }

    pub fn successor_provider_run_id(&self, leased_agent: &LeasedAgent, requested: &str) -> String {
        if leased_agent.active_home_prompt_id.is_none() {
            let settled_successor = leased_agent.replayable_completion.as_ref().filter(|replay| {
                let Some(home_prompt_id) = replay.home_prompt_id.as_deref() else {
                    return false;
                };
                let Some(admitted_run_id) = self
                    .app
                    .worker_prompt_receipts
                    .get(&leased_agent.id, home_prompt_id)
                    .filter(|record| {
                        record.receipt.execution_lease_id == leased_agent.lease_id
                            && record.receipt.phase
                                == crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Accepted
                    })
                    .and_then(|record| record.receipt.worker_provider_run_id.as_deref())
                else {
                    return false;
                };
                let owns_run = |run_id: &str| {
                    self.app.providers.get_run(run_id).ok().filter(|run| {
                        run.session_id() == leased_agent.backing_session_id
                            && run.agent_instance_id()
                                == Some(leased_agent.backing_agent_id.as_str())
                    })
                };
                let Some(admitted_run) = owns_run(admitted_run_id) else {
                    return false;
                };
                let Some(requested_run) = owns_run(requested) else {
                    return false;
                };
                let Some(replay_run) = owns_run(&replay.provider_run_id) else {
                    return false;
                };
                admitted_run.state() == crate::provider::ProviderRunState::Ended
                    && requested_run.state() == crate::provider::ProviderRunState::Ended
                    && (requested == admitted_run_id
                        || (requested_run.started_at_ms() >= admitted_run.started_at_ms()
                            && replay_run.started_at_ms() >= requested_run.started_at_ms()))
            });
            return settled_successor.map_or_else(
                || requested.to_string(),
                |replay| replay.provider_run_id.clone(),
            );
        }
        let Ok(requested_run) = self.app.providers.get_run(requested) else {
            return requested.to_string();
        };
        if requested_run.state() != crate::provider::ProviderRunState::Ended
            || requested_run.session_id() != leased_agent.backing_session_id
            || requested_run.agent_instance_id() != Some(leased_agent.backing_agent_id.as_str())
        {
            return requested.to_string();
        }
        // The active home turn stays with the agent's newest run until its completion is
        // projected, so a replacement that already exited is still the one to answer for.
        let current = self
            .app
            .providers
            .get_run_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .or_else(|| {
                self.app.providers.get_latest_run_for_agent(
                    &leased_agent.backing_session_id,
                    &leased_agent.backing_agent_id,
                )
            });
        current.map_or_else(|| requested.to_string(), |run| run.id().to_string())
    }

    pub fn pump_leased_runtime_projections(
        &mut self,
    ) -> Result<Vec<(String, RelayPeerEvent)>, DaemonError> {
        self.admit_leased_turns_waiting_for_capacity();
        let leased_agents = self.app.leased_agents.values().cloned().collect::<Vec<_>>();
        let mut events = Vec::new();
        let mut first_error = None;
        for leased_agent in leased_agents {
            match self.pump_one_leased_projection(&leased_agent) {
                Ok(Some(event)) => events.push(event),
                Ok(None) => (),
                Err(error) => {
                    tracing::warn!(%error, agent = %leased_agent.id, "leased projection will retry");
                    first_error.get_or_insert(error);
                }
            }
        }
        // A later failure cannot retract a committed event from another agent.
        if events.is_empty() {
            if let Some(error) = first_error {
                return Err(error);
            }
        }
        Ok(events)
    }

    fn active_home_prompt_run(
        &self,
        leased_agent: &LeasedAgent,
        home_prompt_id: &str,
    ) -> Option<String> {
        self.app
            .worker_prompt_receipts
            .get(&leased_agent.id, home_prompt_id)
            .and_then(|record| record.receipt.worker_provider_run_id.clone())
            .or_else(|| {
                self.app
                    .leased_workflow_turns
                    .values()
                    .find(|binding| {
                        binding.leased_agent_id == leased_agent.id
                            && binding.home_prompt_id == home_prompt_id
                    })
                    .map(|binding| binding.provider_run_id.clone())
            })
            .or_else(|| {
                self.app
                    .providers
                    .get_run_for_agent(
                        &leased_agent.backing_session_id,
                        &leased_agent.backing_agent_id,
                    )
                    .map(|run| run.id().to_string())
            })
    }

    fn pump_one_leased_projection(
        &mut self,
        leased_agent: &LeasedAgent,
    ) -> Result<Option<(String, RelayPeerEvent)>, DaemonError> {
        // Retry an unsolicited batch from the run that produced it, even
        // if another run has since become current. Never consume a batch
        // belonging to the home's numbered drain, and if a home prompt has
        // since started on the same run, only finish an already-frozen
        // pre-prompt delivery; unfrozen Pump inputs on that same run are
        // adopted by the home's numbered drain so the active prompt commits
        // with durable delivery retention. If the active home prompt is on a
        // different run, still finish the older run's unfrozen Pump batch so
        // it clears `pending_projection_inputs` and unblocks the new run.
        // If a frozen delivery is already waiting to commit for this agent,
        // only retry it if it belongs to Pump; never let another run overwrite it.
        if let Some(pending_run) = self
            .app
            .pending_leased_deliveries
            .get(&leased_agent.id)
            .map(|pending| pending.run.clone())
        {
            let is_pump = self
                .app
                .pending_projection_inputs
                .get(&(leased_agent.id.clone(), pending_run.clone()))
                .is_some_and(|inputs| inputs.path == ProjectionPath::Pump);
            if is_pump {
                return self.drain_leased_runtime_projection(&leased_agent.id, &pending_run, false);
            }
            // Retry committing a frozen Acknowledged batch so it becomes durably retained
            // in `unacknowledged` once writes succeed again, rather than wedging newer runs
            // or discarding drained inputs silently. Do not emit it as an unnumbered relay
            // push: the home's authoritative numbered drain will deliver and acknowledge it
            // once under its durable sequence, avoiding duplicate writes on home.
            let _ = self.commit_pending_delivery(&leased_agent.id)?;
            return Ok(None);
        }
        if let Some(run) = self
            .app
            .pending_projection_inputs
            .iter()
            .find(|((agent_id, _), inputs)| {
                agent_id == &leased_agent.id && inputs.path == ProjectionPath::Pump
            })
            .map(|((_, run), _)| run.clone())
        {
            let active_prompt_on_different_run = leased_agent
                .active_home_prompt_id
                .as_deref()
                .is_some_and(|home_prompt_id| {
                    self.active_home_prompt_run(leased_agent, home_prompt_id)
                        .is_some_and(|active_run| active_run != run)
                });
            if leased_agent.active_home_prompt_id.is_none()
                || active_prompt_on_different_run
                || self
                    .app
                    .pending_leased_deliveries
                    .get(&leased_agent.id)
                    .is_some_and(|pending| pending.run == run)
            {
                return self.drain_leased_runtime_projection(&leased_agent.id, &run, false);
            }
            return Ok(None);
        }
        // Home-origin prompts have their own authoritative drain loop. Let that
        // request/response path consume output and completion records so the
        // best-effort relay event pump cannot race it and mark records projected
        // before the home kernel has actually received them.
        if leased_agent.active_home_prompt_id.is_some()
            || self
                .app
                .pending_leased_deliveries
                .contains_key(&leased_agent.id)
        {
            return Ok(None);
        }
        let Some(provider_run) = self
            .app
            .providers
            .get_run_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .or_else(|| {
                self.app.providers.get_latest_run_for_agent(
                    &leased_agent.backing_session_id,
                    &leased_agent.backing_agent_id,
                )
            })
        else {
            return Ok(None);
        };
        let provider_run_id = provider_run.id().to_string();
        // Managed runs that answered a home-origin prompt stay on the home's authoritative
        // drain loop (including while a held background task waits for the provider's follow-up
        // turn). Do not let the best-effort relay event pump consume output or notification-end
        // records ahead of it.
        if provider_run.client_interface().is_chariox()
            && leased_agent
                .replayable_completion
                .as_ref()
                .is_some_and(|replay| {
                    replay.provider_run_id == provider_run_id && replay.home_prompt_id.is_some()
                })
        {
            return Ok(None);
        }
        let _ = provider_output::ProviderOutputPump::new(self.app).pump_provider_output(
            provider_output::ProviderOutputPumpRequest {
                session_id: &leased_agent.backing_session_id,
                provider_run_id: &provider_run_id,
                recipient_attachment_ids: vec![leased_agent.backing_attachment_id.clone()],
                initial_liveness_already_checked: false,
            },
        )?;
        let _ = self.recover_idle_leased_prompt_queue(&leased_agent.id)?;
        self.drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
    }

    pub fn recover_idle_leased_prompt_queue(
        &mut self,
        leased_agent_id: &str,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        if self
            .app
            .prompt_owner_active_prompt_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )?
            .is_some()
        {
            return Ok(None);
        }
        let started = self.app.advance_next_queued_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        )?;
        if let Some(prompt) = started.as_ref() {
            crate::logging::info_with_fields(
                "daemon.remote_prompt_dispatch",
                "recovered idle leased prompt queue",
                serde_json::json!({
                    "leased_agent_id": leased_agent.id,
                    "session_id": leased_agent.backing_session_id,
                    "agent_id": leased_agent.backing_agent_id,
                    "prompt_id": prompt.id(),
                }),
            );
        }
        Ok(started)
    }

    pub fn project_remote_runtime_projection(
        &mut self,
        authority: crate::runtime::relay_peer_authority::RemoteProjectionAuthority,
        event: crate::transport::relay_peer::RelayPeerEvent,
    ) -> Result<RemoteRuntimeProjectionOutcome, DaemonError> {
        self.project_remote_runtime_projection_with_sequence(authority, event, None)
    }

    pub fn project_remote_runtime_projection_with_sequence(
        &mut self,
        authority: crate::runtime::relay_peer_authority::RemoteProjectionAuthority,
        event: crate::transport::relay_peer::RelayPeerEvent,
        projection_sequence: Option<u64>,
    ) -> Result<RemoteRuntimeProjectionOutcome, DaemonError> {
        let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id,
            home_agent_id,
            provider_run_id,
            provider_run,
            prompts,
            output_chunks,
            notices,
            completions,
        } = event;
        let accounting_pending = provider_run
            .as_ref()
            .and_then(|run| run.pending_turn_accounting_prompt())
            .map(str::to_string);
        let accounting_provider = provider_run.as_ref().map(|run| run.provider().to_string());
        let session_id = home_session_id.as_str();
        let agent_id = home_agent_id.as_str();
        let provider_run_id = provider_run_id.as_str();

        let session = self.app.sessions.get_session(session_id)?;
        let mut outcome = RemoteRuntimeProjectionOutcome::default();
        // A held task's run speaks with no prompt active: it only reports output and the end
        // of the provider's own follow-up turn.
        let held_projection = authority.held_provider_run_id.as_deref() == Some(provider_run_id)
            && self
                .app
                .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
                .is_none();
        let agent = self.app.agents.get_agent(agent_id)?;
        let Some(remote) = agent.remote_execution() else {
            return Ok(outcome);
        };
        if agent.session_id() != session_id
            || remote.execution_lease_id.is_empty()
            || remote.leased_agent_id.is_empty()
            || authority
                .peer
                .authorize_worker(&remote.worker_kernel_id)
                .is_err()
            || authority
                .expected_binding
                .as_ref()
                .is_some_and(|expected| expected != remote)
            || provider_run
                .as_ref()
                .is_some_and(|run| run.id() != provider_run_id)
        {
            return Ok(outcome);
        }
        if let Some(expected) = authority.expected_prompt_id.as_deref() {
            if self
                .app
                .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
                .as_ref()
                .is_none_or(|prompt| {
                    prompt.id() != expected
                        || !matches!(
                            prompt.status(),
                            PromptStatus::Running | PromptStatus::Cancelling
                        )
                })
            {
                return Ok(outcome);
            }
        }
        {
            let admitted = match remote.active_worker_provider_run_id.as_deref() {
                Some(current) => current == provider_run_id,
                // Native TUI prompts originate on the worker. Managed prompts
                // instead acquire their run binding through dispatch ACK/recovery;
                // old snapshots cannot recreate it after a profile switch.
                None => {
                    held_projection
                        || provider_run
                            .as_ref()
                            .is_some_and(|run| !run.client_interface().is_chariox())
                }
            };
            if !admitted {
                return Ok(outcome);
            }
        }
        outcome.accepted = true;
        let leased_agent_id = agent
            .remote_execution()
            .map(|remote| remote.leased_agent_id.clone())
            .unwrap_or_else(|| agent_id.to_string());
        let projected_provider_run_id =
            crate::provider::projected_leased_provider_run_id(&leased_agent_id, provider_run_id);
        let projected_usage = provider_run.as_ref().map(|run| {
            (
                run.usage(),
                run.provider().to_string(),
                run.turn_accounting_model().unwrap_or("unknown").to_string(),
            )
        });
        let worker_adapter = provider_run
            .as_ref()
            .map(|run| run.adapter_key().to_string());
        if let Some(provider_run) = provider_run {
            let projected_run = provider_run.projected_for_home_agent_with_id(
                projected_provider_run_id.clone(),
                session_id.to_string(),
                agent_id.to_string(),
            );
            let projected_run = self
                .app
                .update_remote_provider_run_projection(projected_run);
            outcome.held_run_ended = held_projection
                && projected_run.state() == crate::provider::ProviderRunState::Ended;
            if !held_projection {
                let _ = self
                    .app
                    .sessions
                    .set_active_provider_run(session_id, Some(projected_run.id().to_string()));
            }
            if let Ok(agent) = self.app.agents.get_agent(agent_id) {
                if agent.remote_execution().is_some() && !held_projection {
                    let _ = self
                        .app
                        .agents
                        .set_remote_execution_active_worker_provider_run_id(
                            agent_id,
                            Some(provider_run_id.to_string()),
                        );
                    // Only the home commits a provider switch or managed profile update; a
                    // lagging event of the previous worker run must not revert it.
                    if agent.provider() == projected_run.provider() {
                        let merged_resume = projected_run
                            .resume_state()
                            .with_preserved_remembered_sessions(agent.provider_resume_state());
                        if projected_run.client_interface().is_chariox() {
                            if !projected_run.resume_state().is_empty() {
                                let _ = self
                                    .app
                                    .agents
                                    .set_agent_provider_resume_state(agent_id, merged_resume);
                            }
                        } else {
                            let _ = self.app.agents.set_agent_runtime_profile(
                                agent_id,
                                projected_run.provider(),
                                Some(projected_run.model().to_string()),
                                projected_run
                                    .variant()
                                    .map(str::to_string)
                                    .or_else(|| agent.effort().map(str::to_string)),
                                merged_resume,
                            );
                        }
                    }
                }
            }
        }
        // MP-08 / MP-10 / MP-11: home state uses the admitted projection ID;
        // worker admission and peer requests keep the worker-local run ID.
        let recipient_attachment_ids = self.app.attachments.list_session_attachment_ids(session_id);
        if !held_projection {
            for prompt in prompts {
                self.project_remote_native_prompt_started(
                    session_id,
                    agent_id,
                    &projected_provider_run_id,
                    prompt,
                )?;
            }
        }
        // A tool row of the worker's turn opens or ends a running tool of the home's admitted turn;
        // a late row after the turn settled opens nothing.
        let home_turn_open = self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
            .is_some();
        let store = self.app.operational_history_store();
        let lease = &remote.execution_lease_id;
        if !output_chunks.is_empty()
            && !self
                .app
                .home_projection_output
                .get(agent_id)
                .is_some_and(|last| {
                    last.run == projected_provider_run_id
                        && last.sequence == projection_sequence
                        && (projection_sequence.is_some() || last.unnumbered == output_chunks)
                })
        {
            let number = projection_sequence.map_or_else(
                || format!("push-{}", store.reserve_sequence()),
                |n| n.to_string(),
            );
            let key = format!(
                "leased:{:?}",
                (
                    session_id,
                    agent_id,
                    lease,
                    &projected_provider_run_id,
                    number
                )
            );
            self.app.home_projection_output.insert(
                agent_id.to_owned(),
                super::projection_delivery::HomeOutput {
                    run: projected_provider_run_id.clone(),
                    sequence: projection_sequence,
                    unnumbered: if projection_sequence.is_none() {
                        output_chunks.clone()
                    } else {
                        Vec::new()
                    },
                    key,
                    published: 0,
                },
            );
        }
        let fanout = crate::app::provider_output_fanout::ProviderOutputFanout::new(self.app);
        for (index, chunk) in output_chunks.iter().enumerate() {
            let progress = &self.app.home_projection_output[agent_id];
            if index < progress.published {
                continue;
            }
            let event_id = format!("{}:{index}", progress.key);

            if home_turn_open {
                match chunk.kind {
                    crate::terminal::TerminalOutputKind::ProviderTool => {
                        crate::transport::flow_control::note_projected_prompt_tool_output(
                            self.app,
                            &projected_provider_run_id,
                            chunk.merge_key.as_deref(),
                            &chunk.bytes,
                        );
                    }
                    crate::terminal::TerminalOutputKind::ProviderOutput
                    | crate::terminal::TerminalOutputKind::ProviderReasoning => {
                        crate::transport::flow_control::note_prompt_turn_progress(
                            self.app,
                            &projected_provider_run_id,
                        );
                    }
                    _ => {}
                }
            }
            fanout.fan_out_projection(
                session_id,
                &projected_provider_run_id,
                agent_id,
                chunk,
                recipient_attachment_ids.clone(),
                &event_id,
            )?;
            self.app
                .home_projection_output
                .get_mut(agent_id)
                .expect("current delivery")
                .published = index + 1;
        }
        if !output_chunks.is_empty() || !completions.is_empty() {
            store.flush_leased_answer()?;
        }
        if projection_sequence.is_none() && !output_chunks.is_empty() {
            self.app.home_projection_output.remove(agent_id);
        }
        for notice in notices {
            self.app.record_notice_for_agent_with_kind(
                session_id,
                Some(projected_provider_run_id.as_str()),
                Some(agent_id),
                recipient_attachment_ids.clone(),
                notice.notice_kind,
                notice.message.clone(),
            );
        }
        outcome.notification_failed = completions
            .iter()
            .find(|completion| completion.is_notification_failure())
            .map(|completion| {
                completion
                    .failure
                    .as_ref()
                    .map(|failure| failure.reason.clone())
                    .filter(|reason| !reason.trim().is_empty())
                    .unwrap_or_else(|| "The worker's background follow-up turn failed".to_string())
            });
        outcome.notification_ended = outcome.notification_failed.is_none()
            && completions.iter().any(|completion| {
                completion.is_notification_end() && !completion.is_notification_failure()
            });
        let active_prompt = self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?;
        let matching_completions = active_prompt
            .as_ref()
            .map(|active_prompt| {
                completions
                    .into_iter()
                    .filter(|completion| !completion.is_notification_end())
                    .filter(|completion| match completion.home_prompt_id.as_deref() {
                        Some(prompt_id) => prompt_id == active_prompt.id(),
                        None => unscoped_completion_matches_prompt(active_prompt),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut completion_indexes = std::collections::BTreeMap::<String, usize>::new();
        let mut deduplicated_completions: Vec<RelayProjectedCompletion> =
            Vec::with_capacity(matching_completions.len());
        for completion in matching_completions {
            if let Some(index) = completion_indexes.get(&completion.message_id).copied() {
                if completion.completed_at_ms > deduplicated_completions[index].completed_at_ms {
                    deduplicated_completions[index] = completion;
                }
                continue;
            }
            completion_indexes.insert(
                completion.message_id.clone(),
                deduplicated_completions.len(),
            );
            deduplicated_completions.push(completion);
        }
        let matching_completions = deduplicated_completions;
        if let Some((prompt, adapter)) = active_prompt.as_ref().zip(worker_adapter.as_deref()) {
            let owner_user_id = crate::account_profile::provider_account_authority_owner_user_id(
                &self.app.config,
                session.owner_user_id(),
            );
            let raw_profile = self
                .app
                .agents()
                .get_agent(agent_id)
                .ok()
                .and_then(|agent| agent.account_profile().map(str::to_string));
            let account_profile = self
                .app
                .provider_account_profiles
                .get(
                    &owner_user_id,
                    adapter,
                    raw_profile.as_deref().unwrap_or("default"),
                )
                .ok()
                .map(|profile| profile.profile_id)
                .or(raw_profile);
            for flushed in self
                .app
                .operational_history_store()
                .flush_pending_model_usage()
            {
                crate::runtime::usage_alerts::evaluate_turn_usage_alerts_from_app(
                    self.app,
                    &flushed.session_id,
                    &flushed.agent_id,
                    &flushed.provider,
                    flushed.account_profile.as_deref(),
                    &flushed.owner_user_id,
                    flushed.recorded_at_ms,
                );
            }
            for completion in &matching_completions {
                if completion.home_prompt_id.as_deref() == Some(prompt.id()) {
                    if let Err(error) = self
                        .app
                        .operational_history_store()
                        .save_model_usage_with_account(
                            session_id,
                            agent_id,
                            prompt.id(),
                            &projected_provider_run_id,
                            adapter,
                            account_profile.as_deref(),
                            completion.completed_at_ms,
                            &completion.model_usage,
                        )
                    {
                        self.app
                            .operational_history_store()
                            .queue_failed_model_usage(
                                crate::history::model_usage::PendingModelUsageWrite {
                                    session_id: session_id.to_string(),
                                    agent_id: agent_id.to_string(),
                                    prompt_id: prompt.id().to_string(),
                                    run_id: projected_provider_run_id.clone(),
                                    provider: adapter.to_string(),
                                    account_provider: adapter.to_string(),
                                    claude_session_id: None,
                                    account_profile: account_profile.clone(),
                                    owner_user_id: owner_user_id.clone(),
                                    recorded_at_ms: completion.completed_at_ms,
                                    usage: completion.model_usage.clone(),
                                },
                            );
                        tracing::warn!(
                            session_id,
                            agent_id,
                            %error,
                            "could not record leased model usage; queued for retry"
                        );
                    } else {
                        crate::runtime::usage_alerts::evaluate_turn_usage_alerts_from_app(
                            self.app,
                            session_id,
                            agent_id,
                            adapter,
                            account_profile.as_deref(),
                            &owner_user_id,
                            completion.completed_at_ms,
                        );
                    }
                }
            }
        }
        let saw_completion = !matching_completions.is_empty();
        let projected_settled_at_ms = matching_completions
            .iter()
            .map(|completion| completion.completed_at_ms)
            .max();
        let projected_termination = matching_completions
            .iter()
            .filter_map(|completion| completion.provider_termination.as_ref())
            .max_by_key(|termination| termination.timestamp_ms)
            .cloned();
        let projected_failure = matching_completions
            .iter()
            .filter(|completion| completion.failure.is_some())
            .max_by_key(|completion| completion.completed_at_ms)
            .and_then(|completion| completion.failure.clone())
            .or_else(|| {
                projected_termination
                    .as_ref()
                    .and_then(|termination| termination.failure.clone())
            });
        for completion in &matching_completions {
            self.app.record_assistant_message_completion_for_agent(
                session_id,
                &projected_provider_run_id,
                Some(agent_id),
                recipient_attachment_ids.clone(),
                &completion.message_id,
                completion.completed_at_ms,
            );
        }
        let remote_execution = self
            .app
            .agents
            .get_agent(agent_id)
            .ok()
            .and_then(|agent| agent.remote_execution().cloned());
        if saw_completion {
            outcome.completion_harvest =
                remote_execution
                    .clone()
                    .map(|remote_execution| RemoteCompletionHarvest {
                        remote_execution,
                        provider_run_id: provider_run_id.to_string(),
                    });
        }
        if let Some(active_prompt) = active_prompt {
            let workflow_output_ready = active_prompt.workflow_run_id().is_some()
                && crate::app::workflow_runtime::workflow_prompt_has_completion_output_from_runtime(
                    self.app,
                    session_id,
                    &active_prompt,
                    Some(projected_provider_run_id.as_str()),
                );
            if !saw_completion && !workflow_output_ready {
                return Ok(outcome);
            }
            if accounting_pending.as_deref() == Some(active_prompt.id()) {
                if let Some(binding) = remote_execution.as_ref() {
                    self.app
                        .operational_history
                        .save_pending_leased_accounting(
                            &crate::history::leased_projection::PendingLeasedAccounting {
                                session_id: session_id.into(),
                                agent_id: agent_id.into(),
                                home_prompt_id: active_prompt.id().into(),
                                worker_kernel_id: binding.worker_kernel_id.clone(),
                                worker_machine_id: binding.worker_machine_id.clone(),
                                execution_lease_id: binding.execution_lease_id.clone(),
                                leased_agent_id: binding.leased_agent_id.clone(),
                                provider_run_id: provider_run_id.into(),
                                provider: accounting_provider
                                    .clone()
                                    .expect("pending accounting has a provider run"),
                            },
                        )?;
                }
            }
            self.persist_home_turn_usage(
                session_id,
                agent_id,
                active_prompt.id(),
                &projected_provider_run_id,
                projected_usage,
            )?;
            let intentionally_cancelled = active_prompt.status() == PromptStatus::Cancelling;
            if !intentionally_cancelled
                && active_prompt.workflow_run_id().is_some()
                && !workflow_output_ready
                && crate::app::workflow_output_follow_up::missing_output_is_final(
                    &self.app.durable_state_store(),
                    session_id,
                    &active_prompt,
                    projected_termination.is_some()
                        || self
                            .app
                            .provider_run_projection
                            .get(&projected_provider_run_id)
                            .is_some_and(|run| run.terminal_diagnostic().is_some()),
                )?
            {
                if let (Some(workflow_run_id), Some(workflow_node_run_id)) = (
                    active_prompt.workflow_run_id(),
                    active_prompt.workflow_node_run_id(),
                ) {
                    let message =
                        "provider completed workflow turn without a validated workflow output";
                    let failed_provider = self
                        .app
                        .provider_run_projection
                        .get(&projected_provider_run_id);
                    let provider_diagnostic = projected_failure
                        .as_ref()
                        .map(|failure| failure.reason.clone())
                        .or_else(|| {
                            projected_termination
                                .as_ref()
                                .map(|termination| termination.reason.clone())
                        })
                        .or_else(|| {
                            failed_provider
                                .as_ref()
                                .and_then(|run| run.terminal_diagnostic().map(str::to_string))
                                .filter(|message| !message.trim().is_empty())
                        });
                    let task_failure = provider_diagnostic.as_deref().map(|diagnostic| {
                        projected_failure.clone().unwrap_or_else(|| {
                            crate::provider::TurnOutcome::new(
                                crate::provider::TurnOutcomeKind::ProviderCrashed,
                                true,
                                diagnostic,
                            )
                        })
                    });
                    if provider_diagnostic.is_none()
                        && self.app.follow_up_missing_workflow_output(
                            session_id,
                            &projected_provider_run_id,
                            &active_prompt,
                        )?
                    {
                        return Ok(outcome);
                    }

                    let (failure_kind, failure_message, notice_message) =
                        if let Some(diagnostic) = provider_diagnostic {
                            (
                                crate::session::WorkflowFailureKind::ProviderFailure,
                                diagnostic.clone(),
                                format!("Workflow failed after a turn error: {diagnostic}"),
                            )
                        } else {
                            (
                                crate::session::WorkflowFailureKind::MissingStructuredOutput,
                                message.to_string(),
                                "The workflow stopped: a step gave no usable result.".to_string(),
                            )
                        };
                    let failure = crate::session::WorkflowFailureEvent::new(
                        failure_kind,
                        workflow_node_run_id,
                        Vec::new(),
                        failure_message,
                    );
                    let _ = self.app.sessions_mut().record_workflow_failure_event(
                        session_id,
                        workflow_run_id,
                        failure,
                    );
                    self.app.sessions_mut().fail_workflow_node_run(
                        session_id,
                        workflow_run_id,
                        workflow_node_run_id,
                        failed_provider.as_ref().map(Into::into),
                    )?;
                    self.app.record_error_notice(
                        session_id,
                        Some(projected_provider_run_id.as_str()),
                        recipient_attachment_ids.clone(),
                        notice_message,
                    );
                    let _ = crate::app::KernelSessionReadService::new(self.app)
                        .session_snapshot(session_id);
                    let settled_at_ms =
                        projected_settled_at_ms.unwrap_or_else(crate::session::unix_epoch_ms);
                    let Some(completed) =
                        self.app.prompt_owner_commit_projected_remote_completion(
                            crate::app::prompt_state_owner::ProjectedRemoteCompletion {
                                session_id,
                                agent_id,
                                expected_prompt_id: active_prompt.id(),
                                leased_agent_id: &leased_agent_id,
                                worker_provider_run_id: provider_run_id,
                                settled_at_ms,
                                provider_termination: projected_termination.clone(),
                                failure: task_failure.clone(),
                                projection_sequence,
                            },
                            |app, completed| {
                                let cancelled = completed.status() == PromptStatus::Cancelled;
                                record_projected_prompt_settlement_on(
                                    app,
                                    session_id,
                                    agent_id,
                                    completed,
                                    &projected_provider_run_id,
                                    settled_at_ms,
                                    if cancelled {
                                        None
                                    } else {
                                        projected_termination.clone()
                                    },
                                    if cancelled {
                                        None
                                    } else {
                                        projected_failure.clone().or_else(|| {
                                            Some(crate::provider::TurnOutcome::new(
                                                crate::provider::TurnOutcomeKind::Other,
                                                false,
                                                message,
                                            ))
                                        })
                                    },
                                );
                            },
                        )?
                    else {
                        return Ok(outcome);
                    };
                    let cancelled = completed.status() == PromptStatus::Cancelled;
                    if !cancelled {
                        outcome.failure = task_failure;
                        if outcome.failure.is_some() {
                            let _ = self
                                .app
                                .agents()
                                .mark_unexpected_provider_exit_error(agent_id, true);
                        }
                    }
                    crate::transport::flow_control::clear_prompt_activity(
                        self.app,
                        &projected_provider_run_id,
                    );
                    let _ = crate::app::KernelSessionReadService::new(self.app)
                        .session_snapshot(session_id);
                    outcome.completions.push(PromptCompletion {
                        completed,
                        started_next: None,
                    });
                }
                return Ok(outcome);
            }
            let settled_at_ms =
                projected_settled_at_ms.unwrap_or_else(crate::session::unix_epoch_ms);
            let projected_task_failure = projected_failure.clone().or_else(|| {
                projected_termination.as_ref().map(|termination| {
                    crate::provider::TurnOutcome::new(
                        crate::provider::TurnOutcomeKind::ProviderCrashed,
                        true,
                        &termination.reason,
                    )
                })
            });
            // Commit the prompt removal, unbound worker run, and RemotePromptSettlement in one
            // durable store step before clearing in-memory prompt state (store first, memory
            // second). If Stop already ended this turn or marked it Cancelling, Stop wins.
            let Some(completed) = self.app.prompt_owner_commit_projected_remote_completion(
                crate::app::prompt_state_owner::ProjectedRemoteCompletion {
                    session_id,
                    agent_id,
                    expected_prompt_id: active_prompt.id(),
                    leased_agent_id: &leased_agent_id,
                    worker_provider_run_id: provider_run_id,
                    settled_at_ms,
                    provider_termination: if intentionally_cancelled {
                        None
                    } else {
                        projected_termination.clone()
                    },
                    failure: if intentionally_cancelled {
                        None
                    } else {
                        projected_task_failure.clone()
                    },
                    projection_sequence,
                },
                |app, completed| {
                    let cancelled =
                        intentionally_cancelled || completed.status() == PromptStatus::Cancelled;
                    record_projected_prompt_settlement_on(
                        app,
                        session_id,
                        agent_id,
                        completed,
                        &projected_provider_run_id,
                        settled_at_ms,
                        if cancelled {
                            None
                        } else {
                            projected_termination.clone()
                        },
                        if cancelled {
                            None
                        } else {
                            projected_failure.clone()
                        },
                    );
                },
            )?
            else {
                return Ok(outcome);
            };
            let cancelled =
                intentionally_cancelled || completed.status() == PromptStatus::Cancelled;
            if cancelled {
                crate::app::workflow_runtime::cancel_workflow_prompt_from_runtime(
                    self.app, session_id, &completed,
                )?;
            }
            // A matching worker completion settles the same flow-control turn
            // started by native prompt projection. Clear it before publishing
            // the home snapshot, otherwise completed prompts remain WORKING.
            crate::transport::flow_control::clear_prompt_activity(
                self.app,
                &projected_provider_run_id,
            );
            let _ =
                crate::app::KernelSessionReadService::new(self.app).session_snapshot(session_id);
            if let Some(failure_message) = projected_failure
                .as_ref()
                .map(|failure| failure.reason.as_str())
                .or_else(|| {
                    projected_termination
                        .as_ref()
                        .map(|termination| termination.reason.as_str())
                })
                .filter(|_| !cancelled)
            {
                outcome.failure = projected_task_failure;
                let _ = self
                    .app
                    .agents()
                    .mark_unexpected_provider_exit_error(agent_id, true);
                if let (Some(workflow_run_id), Some(workflow_node_run_id)) = (
                    completed.workflow_run_id(),
                    completed.workflow_node_run_id(),
                ) {
                    let failure = crate::session::WorkflowFailureEvent::new(
                        crate::session::WorkflowFailureKind::ProviderFailure,
                        workflow_node_run_id,
                        Vec::new(),
                        failure_message.to_string(),
                    );
                    let _ = self.app.sessions_mut().record_workflow_failure_event(
                        session_id,
                        workflow_run_id,
                        failure,
                    );
                    let failed_provider = self
                        .app
                        .provider_run_projection
                        .get(&projected_provider_run_id);
                    self.app.sessions_mut().fail_workflow_node_run(
                        session_id,
                        workflow_run_id,
                        workflow_node_run_id,
                        failed_provider.as_ref().map(Into::into),
                    )?;
                }
            } else if !cancelled {
                crate::app::workflow_runtime::complete_workflow_prompt_from_runtime(
                    self.app,
                    session_id,
                    &completed,
                    Some(projected_provider_run_id.as_str()),
                )?;
            }
            if let Some(remote_execution) = remote_execution {
                if self
                    .app
                    .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
                    .is_none()
                {
                    let expected_next = self
                        .app
                        .agent_runtime_projection_store()
                        .next_queued_prompt(session_id, agent_id);
                    let queued_head = expected_next.clone().or(self
                        .app
                        .prompt_owner_peek_next_queued_prompt(session_id, agent_id)?);
                    // Preserve the ordered ordinary queue intent. Workflow heads
                    // use their own deferred dispatch after the app lock is released.
                    let started_next = if queued_head.as_ref().is_some_and(|prompt| {
                        crate::app::workflow_runtime::is_workflow_prompt_source(
                            prompt.source_attachment_id(),
                        )
                    }) {
                        self.app
                            .advance_next_queued_prompt_remote_with_workflow_dispatch(
                                session_id,
                                agent_id,
                                &remote_execution.worker_kernel_id,
                                &remote_execution.leased_agent_id,
                                remote_execution.relay_url.as_deref(),
                                remote_execution.relay_token.as_deref(),
                                expected_next.as_ref(),
                            )?
                    } else {
                        let admitted = crate::app::KernelAgentService::new(self.app)
                            .admit_next_queued_remote_prompt(
                                session_id,
                                agent_id,
                                expected_next.as_ref(),
                            )?;
                        if let Some((prompt, dispatch_intent)) = admitted {
                            outcome.remote_dispatches.push(dispatch_intent);
                            Some(prompt)
                        } else {
                            // Admission admits nothing when the expected head is
                            // stale or the queue head is a workflow prompt. Re-read
                            // the authoritative queue after admission so the
                            // selected candidate, rather than the stale head,
                            // decides which dispatch path owns it.
                            let selected_next = self
                                .app
                                .prompt_owner_peek_next_queued_prompt(session_id, agent_id)?;
                            if selected_next.as_ref().is_some_and(|prompt| {
                                crate::app::workflow_runtime::is_workflow_prompt_source(
                                    prompt.source_attachment_id(),
                                )
                            }) {
                                self.app
                                    .advance_next_queued_prompt_remote_with_workflow_dispatch(
                                        session_id,
                                        agent_id,
                                        &remote_execution.worker_kernel_id,
                                        &remote_execution.leased_agent_id,
                                        remote_execution.relay_url.as_deref(),
                                        remote_execution.relay_token.as_deref(),
                                        selected_next.as_ref(),
                                    )?
                            } else {
                                None
                            }
                        }
                    };
                    // The completion is committed: a focus refresh failure
                    // must not lose it (A10: its home task still settles).
                    if started_next.is_none() {
                        if let Err(error) = self.app.sync_focused_provider_run_if_idle(session_id) {
                            crate::logging::warn_with_fields(
                                "daemon.remote_prompt_dispatch",
                                "focus refresh after a leased completion failed",
                                serde_json::json!({"session_id": session_id, "error": error.to_string()}),
                            );
                        }
                    }
                    outcome.completions.push(PromptCompletion {
                        completed,
                        started_next,
                    });
                } else {
                    outcome.completions.push(PromptCompletion {
                        completed,
                        started_next: None,
                    });
                }
            } else {
                outcome.completions.push(PromptCompletion {
                    completed,
                    started_next: None,
                });
            }
        }
        Ok(outcome)
    }

    fn project_remote_native_prompt_started(
        &mut self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        projected: RelayProjectedPrompt,
    ) -> Result<(), DaemonError> {
        if self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
            .is_some()
        {
            return Ok(());
        }
        let Some(attachment_id) = self
            .app
            .attachments
            .list_session_attachment_ids(session_id)
            .into_iter()
            .next()
        else {
            return Ok(());
        };
        let prompt = PromptQueueItem::new(
            projected.prompt_id,
            &attachment_id,
            agent_id,
            &projected.text,
            PromptStatus::Queued,
        );
        let outcome = self
            .app
            .prompt_owner_submit_projected_native_prompt(session_id, prompt.clone())?;
        self.app.spawn_user_prompt_history_append(
            session_id,
            &attachment_id,
            agent_id,
            prompt.prompt(),
            prompt.attachments(),
        )?;
        if matches!(outcome, PromptSubmissionOutcome::Started { .. }) {
            crate::transport::flow_control::note_prompt_started(self.app, provider_run_id);
        }
        Ok(())
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Preserve explicit prompt identity and independent failure and termination evidence"
)]
fn record_projected_prompt_settlement_on(
    app: &crate::app::DaemonApp,
    session_id: &str,
    agent_id: &str,
    prompt: &PromptQueueItem,
    provider_run_id: &str,
    settled_at_ms: u64,
    provider_termination: Option<crate::provider::ProviderRunTermination>,
    failure: Option<crate::provider::TurnOutcome>,
) {
    let settlement_status = if matches!(
        prompt.status(),
        PromptStatus::Cancelling | PromptStatus::Cancelled
    ) {
        crate::git_observer::CompletedTurnSettlementStatus::Cancelled
    } else if provider_termination.is_some() || failure.is_some() {
        crate::git_observer::CompletedTurnSettlementStatus::Failed
    } else {
        crate::git_observer::CompletedTurnSettlementStatus::Completed
    };
    app.operational_history_store().record_prompt_settlement(
        app.history_archive_enabled(),
        session_id,
        agent_id,
        prompt.id(),
        Some(provider_run_id),
        settled_at_ms,
        settlement_status.as_str(),
        failure.as_ref(),
    );
    app.completed_git_turn_snapshot_store()
        .record_prompt_settlement_with_termination(
            session_id,
            agent_id,
            provider_run_id,
            prompt,
            settled_at_ms,
            Some(prompt.created_at_ms()),
            settlement_status,
            provider_termination,
            failure,
        );
}

fn leased_provider_requires_explicit_completion(
    provider: &str,
    worker_provider_run: Option<&crate::provider::RuntimeProviderRun>,
) -> bool {
    if worker_provider_run.is_some_and(|run| {
        crate::provider::provider_run_uses_structured_prompt_io(run)
            || crate::provider::provider_run_uses_claude_native_bridge(run)
    }) {
        return true;
    }
    let adapter_key = crate::provider::adapter_key_for_provider(provider);
    crate::provider::ExternalProviderObservationPolicy::for_provider(adapter_key)
        .uses_explicit_completion()
}

pub fn leased_provider_run_completion_key(
    leased_agent: &LeasedAgent,
    provider_run_id: &str,
    message_id: &str,
) -> String {
    leased_provider_run_completion_key_for(
        &leased_agent.backing_session_id,
        provider_run_id,
        message_id,
    )
}

pub(super) fn leased_provider_run_completion_key_for(
    backing_session_id: &str,
    provider_run_id: &str,
    message_id: &str,
) -> String {
    format!("{backing_session_id}:{provider_run_id}:{message_id}")
}

fn leased_synthetic_completion_message_id(
    leased_agent: &LeasedAgent,
    provider_run_id: &str,
    backing_active_prompt_id: Option<&str>,
    latest_home_origin_prompt_key: Option<&str>,
    latest_output_history_completion_key: Option<&str>,
    output_chunks: &[RelayProjectedOutputChunk],
) -> String {
    if let Some(prompt_key) = latest_home_origin_prompt_key {
        return format!("leased-{provider_run_id}-completion:{prompt_key}");
    }
    if let Some(output_key) = latest_output_history_completion_key {
        return format!("leased-{provider_run_id}-completion:{output_key}");
    }
    if let Some(prompt_id) = backing_active_prompt_id {
        return format!("leased-{provider_run_id}-completion:{prompt_id}");
    }
    if let Some(chunk) = output_chunks
        .iter()
        .rev()
        .find(|chunk| chunk.kind == TerminalOutputKind::ProviderOutput)
    {
        return format!(
            "leased-{provider_run_id}-completion:{}",
            leased_provider_run_history_chunk_key(leased_agent, provider_run_id, chunk)
        );
    }
    format!("leased-{provider_run_id}-completion:quiet")
}

fn leased_provider_run_history_chunk_key(
    leased_agent: &LeasedAgent,
    provider_run_id: &str,
    chunk: &RelayProjectedOutputChunk,
) -> String {
    leased_provider_run_history_chunk_key_for(
        &leased_agent.backing_session_id,
        provider_run_id,
        chunk,
    )
}

pub(super) fn leased_provider_run_history_chunk_key_for(
    backing_session_id: &str,
    provider_run_id: &str,
    chunk: &RelayProjectedOutputChunk,
) -> String {
    format!(
        "{backing_session_id}:{provider_run_id}:{:?}:{}:{}",
        chunk.kind,
        chunk.merge_key.as_deref().unwrap_or(""),
        stable_bytes_hash(&chunk.bytes)
    )
}

fn leased_provider_run_stream_key(
    leased_agent: &LeasedAgent,
    provider_run_id: &str,
    chunk: &RelayProjectedOutputChunk,
) -> String {
    let prompt_key = leased_home_prompt_projection_key(leased_agent);
    leased_provider_run_stream_key_for(
        &leased_agent.backing_session_id,
        Some(prompt_key.as_str()),
        provider_run_id,
        chunk,
    )
}

pub(super) fn leased_provider_run_stream_key_for(
    backing_session_id: &str,
    home_prompt_key: Option<&str>,
    provider_run_id: &str,
    chunk: &RelayProjectedOutputChunk,
) -> String {
    format!(
        "{backing_session_id}:{provider_run_id}:{}:{:?}:{}",
        home_prompt_key.unwrap_or("no-prompt"),
        chunk.kind,
        chunk.merge_key.as_deref().unwrap_or("")
    )
}

fn leased_home_prompt_projection_key(leased_agent: &LeasedAgent) -> String {
    leased_agent
        .active_home_prompt_id
        .clone()
        .or_else(|| {
            leased_agent
                .replayable_completion
                .as_ref()
                .and_then(|completion| completion.home_prompt_id.clone())
        })
        .or_else(|| {
            leased_agent
                .active_home_prompt_started_at_ms
                .map(|started_at_ms| format!("started-{started_at_ms}"))
        })
        .unwrap_or_else(|| "no-prompt".to_string())
}

fn stable_bytes_hash(bytes: &[u8]) -> u64 {
    let mut hash = 14_695_981_039_346_656_037_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(1_099_511_628_211);
    }
    hash
}

fn stable_prompt_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn unscoped_completion_matches_prompt(prompt: &PromptQueueItem) -> bool {
    prompt.durable_operation_id().is_none()
        && prompt.durable_recovery_operation_id().is_none()
        && prompt.workflow_run_id().is_none()
}

#[cfg(test)]
fn settle_exact_leased_fixture_cleanup(
    app: &mut crate::app::DaemonApp,
    leased: &LeasedAgent,
    provider_run_id: &str,
) {
    let run = app.providers.get_run(provider_run_id).unwrap();
    assert_eq!(run.session_id(), leased.backing_session_id);
    assert_eq!(
        run.agent_instance_id(),
        Some(leased.backing_agent_id.as_str())
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match RemoteLeaseRuntime::new(app).destroy_leased_agent(&leased.id) {
            Ok(()) => break,
            Err(DaemonError::AgentWorkerCleanup { agent_id, source })
                if agent_id == leased.id
                    && matches!(source.as_ref(), DaemonError::PtyCleanup {
                        provider_run_id: pending_run, message
                    } if pending_run == provider_run_id
                        && message == "provider descendants have not exited; ownership retained for retry")
                    && std::time::Instant::now() < deadline =>
            {
                // The same lease and its exact process witnesses remain owned until cleanup ends.
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => panic!("the exact leased worker cleanup must complete: {result:?}"),
        }
    }
    assert!(RemoteLeaseRuntime::new(app)
        .leased_agent_snapshot_for_test(&leased.id)
        .is_none());
}

#[cfg(test)]
mod explicit_completion_tests {
    use super::*;
    use crate::config::DaemonConfig;
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderClientInterface, ProviderLaunchResult,
        RuntimeProviderRun,
    };
    use crate::session::PromptSubmissionOutcome;

    #[test]
    fn unscoped_completion_only_matches_native_origin_prompts() {
        let native = PromptQueueItem::new(
            "native-prompt",
            "attachment-1",
            "agent-1",
            "native prompt",
            PromptStatus::Running,
        );
        assert!(unscoped_completion_matches_prompt(&native));
        assert!(!unscoped_completion_matches_prompt(
            &native
                .clone()
                .with_durable_operation("operation-1", "fingerprint-1")
        ));
        assert!(!unscoped_completion_matches_prompt(
            &native.clone().with_workflow_context("workflow-1", "node-1")
        ));
        let mut recovering = native;
        recovering.begin_durable_recovery_operation();
        assert!(!unscoped_completion_matches_prompt(&recovering));
    }

    fn provider_run(
        id: &str,
        session_id: &str,
        agent_id: &str,
        adapter_key: &str,
        provider: &str,
        client_interface: ProviderClientInterface,
    ) -> RuntimeProviderRun {
        let request = LaunchProviderRequest::new(
            session_id,
            adapter_key,
            provider,
            "default",
            "claude-sonnet-4-6",
        )
        .with_agent_id(agent_id)
        .with_client_interface(client_interface);
        RuntimeProviderRun::new(
            id,
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: format!("{adapter_key}:{provider}:claude-sonnet-4-6"),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        )
    }

    #[test]
    fn remote_provider_projection_does_not_regress_to_starting() {
        let store = crate::runtime::projection::ProviderRunProjectionStore::default();
        let mut running = provider_run(
            "provider-run-1",
            "session-1",
            "agent-1",
            "managed-dev-stub",
            "managed-dev-stub",
            ProviderClientInterface::Chariox,
        );
        running.mark_running();
        store.update_remote_snapshot(running);

        let stale_starting = provider_run(
            "provider-run-1",
            "session-1",
            "agent-1",
            "managed-dev-stub",
            "managed-dev-stub",
            ProviderClientInterface::Chariox,
        );
        let retained = store.update_remote_snapshot(stale_starting);

        assert_eq!(retained.state(), crate::provider::ProviderRunState::Running);
        assert_eq!(
            store
                .get("provider-run-1")
                .expect("provider projection should remain available")
                .state(),
            crate::provider::ProviderRunState::Running
        );
    }

    fn append_accounting_fixture(
        app: &crate::app::DaemonApp,
        leased: &LeasedAgent,
        prompt: &str,
        run: &str,
        value: serde_json::Value,
    ) {
        app.operational_history_store()
            .append_operational_event(
                crate::history::HistoryEventKind::ProviderStatus,
                None,
                None,
                std::collections::BTreeMap::from([(
                    crate::usage_accounting::report::METADATA_KEY.into(),
                    value,
                )]),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(leased.backing_session_id.clone()),
                    agent_id: Some(leased.backing_agent_id.clone()),
                    prompt_id: Some(prompt.into()),
                    provider_run_id: Some(run.into()),
                    ..Default::default()
                },
            )
            .unwrap();
    }

    #[test]
    fn an_accounting_read_failure_delivers_output_and_completion_then_recovers_usage() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease("home", "session", "agent", false, "user")
            .unwrap();
        let leased = RemoteLeaseRuntime::new(&mut app)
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
            .unwrap();
        let (run_id, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased.id, "accounting retry", Vec::new())
            .unwrap();
        let PromptSubmissionOutcome::Started { prompt } = outcome else {
            panic!("worker prompt starts");
        };
        correlate_home_prompt(&mut app, &leased, &run_id, "home-accounting-retry");
        app.append_history_entry(
            &leased.backing_session_id,
            crate::history::SessionHistoryEntry::provider_output(
                &leased.backing_session_id,
                &run_id,
                Some(&leased.backing_agent_id),
                TerminalOutputKind::ProviderOutput,
                Some("accounting-retry-output".into()),
                "output survives an unavailable accounting read",
            ),
        );
        let measured = crate::usage_accounting::codex_usage(&serde_json::json!({
            "inputTokens": 30, "cachedInputTokens": 10, "outputTokens": 7
        }))
        .unwrap();
        let mut run = app.providers.get_run(&run_id).unwrap();
        run.set_turn_accounting_model(Some("stale-snapshot-model".into()));
        run.set_usage(crate::provider::ProviderRunTokenUsage {
            accounting: Some(measured),
            turn_accounting: Some(measured),
            ..Default::default()
        });
        app.providers_mut().insert_run_for_test(run.clone());
        let completed = app
            .complete_active_prompt(
                &leased.backing_session_id,
                &leased.backing_agent_id,
                Some(&run_id),
            )
            .unwrap();
        assert_eq!(completed.completed.id(), prompt.id());
        // Real indexed lookup fails decoding this turn exactly once. Replace the
        // latest row with a valid receipt before requesting the recovery drain.
        append_accounting_fixture(
            &app,
            &leased,
            prompt.id(),
            &run_id,
            serde_json::json!({"malformed":true}),
        );
        let (_, event) = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(&leased.id, &run_id, false, true)
            .expect("accounting read failure must not discard the committed output batch")
            .expect("output and completion still deliver");
        let RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            completions,
            notices,
            provider_run,
            ..
        } = event;
        assert_eq!(
            output_chunks
                .iter()
                .flat_map(|chunk| chunk.bytes.clone())
                .collect::<Vec<_>>(),
            b"output survives an unavailable accounting read"
        );
        assert_eq!(completions.len(), 1);
        assert_eq!(
            completions[0].home_prompt_id.as_deref(),
            Some("home-accounting-retry")
        );
        assert_eq!(
            notices
                .iter()
                .filter(|notice| notice
                    .message
                    .starts_with("Leased turn accounting is unavailable:"))
                .count(),
            1
        );
        let projected = provider_run.unwrap();
        assert_eq!(projected.turn_accounting_model(), None);
        assert_eq!(projected.usage().turn_accounting, None);
        assert_eq!(projected.usage().accounting, None);
        append_accounting_fixture(
            &app,
            &leased,
            prompt.id(),
            &run_id,
            serde_json::to_value(crate::usage_accounting::report::TurnUsage {
                session_id: leased.backing_session_id.clone(),
                agent_id: leased.backing_agent_id.clone(),
                parent_agent_id: None,
                prompt_id: prompt.id().into(),
                provider_run_id: run_id.clone(),
                provider: run.provider().into(),
                model: "measured-recovered-model".into(),
                completed: true,
                usage: Some(measured),
                provider_counters: Some(measured),
            })
            .unwrap(),
        );
        let (_, recovered) = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(&leased.id, &run_id, false, true)
            .unwrap()
            .expect("same completion retries the now-available accounting lookup");
        let RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks: recovered_output,
            completions: recovered_completions,
            notices: recovered_notices,
            provider_run,
            ..
        } = recovered;
        assert!(
            recovered_output.is_empty(),
            "already delivered output is not duplicated"
        );
        assert_eq!(recovered_completions, completions);
        assert!(!recovered_notices.iter().any(|notice| notice
            .message
            .starts_with("Leased turn accounting is unavailable:")));
        let recovered = provider_run.unwrap();
        assert_eq!(
            recovered.turn_accounting_model(),
            Some("measured-recovered-model")
        );
        assert_eq!(recovered.usage().turn_accounting, Some(measured));
        assert_eq!(recovered.usage().accounting, Some(measured));
        if let Some((
            _,
            RelayPeerEvent::LeasedRuntimeProjection {
                output_chunks,
                completions,
                ..
            },
        )) = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased.id, &run_id, false)
            .unwrap()
        {
            assert!(output_chunks.is_empty());
            assert!(
                completions.is_empty(),
                "ordinary polling still deduplicates completion"
            );
        }
        settle_exact_leased_fixture_cleanup(&mut app, &leased, &run_id);
    }

    #[test]
    fn successor_accounting_requires_the_matching_receipt_at_the_drain() {
        use crate::durable_state::worker_prompt_receipts::{
            WorkerPromptReceipt, WorkerPromptReceiptPhase, WorkerPromptReceiptRecord,
        };
        for receipt_case in ["missing", "wrong-lease", "wrong-run"] {
            let mut config = DaemonConfig::for_tests();
            config.accept_remote_leases = true;
            let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
            let lease = RemoteLeaseRuntime::new(&mut app)
                .create_execution_lease("home", "session", "agent", false, "user")
                .unwrap();
            let leased = RemoteLeaseRuntime::new(&mut app)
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
                .unwrap();
            let (predecessor, outcome) = RemoteLeaseRuntime::new(&mut app)
                .submit_leased_prompt(&leased.id, "scoped successor", Vec::new())
                .unwrap();
            let PromptSubmissionOutcome::Started { prompt } = outcome else {
                panic!("worker prompt starts");
            };
            let home = "home-negative-successor";
            app.leased_agents
                .get_mut(&leased.id)
                .unwrap()
                .active_home_prompt_id = Some(home.into());
            if receipt_case != "missing" {
                app.worker_prompt_receipts
                    .persist(WorkerPromptReceiptRecord {
                        leased_agent_id: leased.id.clone(),
                        receipt: WorkerPromptReceipt {
                            home_prompt_id: home.into(),
                            worker_provider_run_id: Some(if receipt_case == "wrong-run" {
                                "unrelated-run".into()
                            } else {
                                predecessor.clone()
                            }),
                            execution_lease_id: if receipt_case == "wrong-lease" {
                                "another-lease".into()
                            } else {
                                leased.lease_id.clone()
                            },
                            phase: WorkerPromptReceiptPhase::Accepted,
                        },
                        caller: None,
                        backing_prompt_id: Some(prompt.id().into()),
                    })
                    .unwrap();
            }
            let mut ended = app.providers.get_run(&predecessor).unwrap();
            ended.mark_ended();
            app.providers_mut().insert_run_for_test(ended);
            let mut successor = provider_run(
                "negative-successor",
                &leased.backing_session_id,
                &leased.backing_agent_id,
                "managed-dev-stub",
                "managed-dev-stub",
                ProviderClientInterface::Chariox,
            );
            successor.mark_ended();
            let measured = crate::usage_accounting::codex_usage(
                &serde_json::json!({"inputTokens":30,"cachedInputTokens":10,"outputTokens":7}),
            )
            .unwrap();
            append_accounting_fixture(
                &app,
                &leased,
                prompt.id(),
                successor.id(),
                serde_json::to_value(crate::usage_accounting::report::TurnUsage {
                    session_id: leased.backing_session_id.clone(),
                    agent_id: leased.backing_agent_id.clone(),
                    parent_agent_id: None,
                    prompt_id: prompt.id().into(),
                    provider_run_id: successor.id().into(),
                    provider: successor.provider().into(),
                    model: "foreign-successor-model".into(),
                    completed: true,
                    usage: Some(measured),
                    provider_counters: Some(measured),
                })
                .unwrap(),
            );
            app.providers_mut().insert_run_for_test(successor);
            app.complete_active_prompt(
                &leased.backing_session_id,
                &leased.backing_agent_id,
                Some("negative-successor"),
            )
            .unwrap();
            let (_, first) = RemoteLeaseRuntime::new(&mut app)
                .drain_leased_runtime_projection_with_recovery(
                    &leased.id,
                    &predecessor,
                    false,
                    true,
                )
                .unwrap()
                .expect("owned successor still projects without unverified accounting");
            let RelayPeerEvent::LeasedRuntimeProjection {
                provider_run_id,
                provider_run,
                completions,
                ..
            } = first;
            assert_eq!(provider_run_id, "negative-successor");
            assert!(
                completions.is_empty(),
                "unverified backing prompt cannot settle Home"
            );
            assert_eq!(
                app.leased_agents
                    .get(&leased.id)
                    .unwrap()
                    .active_home_prompt_id
                    .as_deref(),
                Some(home)
            );
            let first = provider_run.unwrap();
            assert_eq!(first.turn_accounting_model(), None, "{receipt_case}");
            assert_eq!(first.usage().turn_accounting, None, "{receipt_case}");
            assert_eq!(first.usage().accounting, None, "{receipt_case}");
            let (_, recovery) = RemoteLeaseRuntime::new(&mut app)
                .drain_leased_runtime_projection_with_recovery(
                    &leased.id,
                    &predecessor,
                    false,
                    true,
                )
                .unwrap()
                .expect("unverified receipt remains pending on recovery");
            let RelayPeerEvent::LeasedRuntimeProjection {
                provider_run_id,
                provider_run,
                completions,
                ..
            } = recovery;
            assert_eq!(provider_run_id, "negative-successor");
            assert!(
                completions.is_empty(),
                "recovery cannot settle an unverified Home prompt"
            );
            assert_eq!(
                app.leased_agents
                    .get(&leased.id)
                    .unwrap()
                    .active_home_prompt_id
                    .as_deref(),
                Some(home)
            );
            let recovery = provider_run.unwrap();
            assert_eq!(recovery.turn_accounting_model(), None, "{receipt_case}");
            assert_eq!(recovery.usage().turn_accounting, None, "{receipt_case}");
            assert_eq!(recovery.usage().accounting, None, "{receipt_case}");
            settle_exact_leased_fixture_cleanup(&mut app, &leased, &predecessor);
        }
    }

    #[test]
    fn a_lost_successor_completion_replays_for_its_admitted_predecessor() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .unwrap();
        let leased = RemoteLeaseRuntime::new(&mut app)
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
            .unwrap();
        let (predecessor, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased.id, "complete after provider sign-in", Vec::new())
            .unwrap();
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
        let backing_prompt_id = app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased.backing_session_id,
                &leased.backing_agent_id,
            )
            .unwrap()
            .unwrap()
            .id()
            .to_string();
        assert_ne!(backing_prompt_id, "home-successor-prompt");
        correlate_home_prompt(&mut app, &leased, &predecessor, "home-successor-prompt");
        let mut ended = app.providers.get_run(&predecessor).unwrap();
        ended.mark_ended();
        app.providers_mut().insert_run_for_test(ended);
        let mut successor = provider_run(
            "completed-successor",
            &leased.backing_session_id,
            &leased.backing_agent_id,
            "managed-dev-stub",
            "managed-dev-stub",
            ProviderClientInterface::Chariox,
        );
        let measured = crate::usage_accounting::codex_usage(&serde_json::json!({
            "inputTokens": 30, "cachedInputTokens": 10, "outputTokens": 7
        }))
        .unwrap();
        append_accounting_fixture(
            &app,
            &leased,
            &backing_prompt_id,
            "completed-successor",
            serde_json::to_value(crate::usage_accounting::report::TurnUsage {
                session_id: leased.backing_session_id.clone(),
                agent_id: leased.backing_agent_id.clone(),
                parent_agent_id: None,
                prompt_id: backing_prompt_id.clone(),
                provider_run_id: "completed-successor".into(),
                provider: successor.provider().into(),
                model: "measured-successor-model".into(),
                completed: true,
                usage: Some(measured),
                provider_counters: Some(measured),
            })
            .unwrap(),
        );
        successor.mark_ended();
        app.providers_mut().insert_run_for_test(successor);
        let settled = app
            .complete_active_prompt(
                &leased.backing_session_id,
                &leased.backing_agent_id,
                Some("completed-successor"),
            )
            .unwrap();
        assert_eq!(settled.completed.id(), backing_prompt_id);
        // The stub's public prompt settlement emits the completion to replay.
        let first = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(&leased.id, &predecessor, false, true)
            .unwrap()
            .expect("the first response must introduce and complete the successor");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run_id,
            completions,
            provider_run: first_accounting_run,
            ..
        } = first.1;
        assert_eq!(provider_run_id, "completed-successor");
        assert_eq!(completions.len(), 1, "{completions:?}");
        assert_eq!(
            completions[0].message_id,
            format!("prompt-complete:{backing_prompt_id}")
        );
        assert_eq!(
            completions[0].home_prompt_id.as_deref(),
            Some("home-successor-prompt")
        );
        let first_accounting_run = first_accounting_run.unwrap();
        assert_eq!(
            first_accounting_run.turn_accounting_model(),
            Some("measured-successor-model")
        );
        assert_eq!(first_accounting_run.usage().turn_accounting, Some(measured));
        assert_eq!(first_accounting_run.usage().accounting, Some(measured));
        assert!(app
            .leased_agents
            .get(&leased.id)
            .unwrap()
            .active_home_prompt_id
            .is_none());
        // Discard that response: the home still requests the original admitted run.
        let repeated = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(&leased.id, &predecessor, false, true)
            .unwrap()
            .expect("the original request must recover the settled successor");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run_id,
            completions: replayed,
            provider_run: replayed_accounting_run,
            ..
        } = repeated.1;
        assert_eq!(provider_run_id, "completed-successor");
        assert_eq!(replayed, completions);
        let replayed_accounting_run = replayed_accounting_run.unwrap();
        assert_eq!(
            replayed_accounting_run.turn_accounting_model(),
            Some("measured-successor-model")
        );
        assert_eq!(
            replayed_accounting_run.usage().turn_accounting,
            Some(measured)
        );
        assert_eq!(replayed_accounting_run.usage().accounting, Some(measured));
        let settled_lease = app.leased_agents.get(&leased.id).unwrap().clone();
        let mut wrong_lease = settled_lease.clone();
        wrong_lease.lease_id = "another-lease".into();
        assert_eq!(
            RemoteLeaseRuntime::new(&mut app).successor_provider_run_id(&wrong_lease, &predecessor),
            predecessor,
            "a different lease cannot reuse the association"
        );
        assert_eq!(
            RemoteLeaseRuntime::new(&mut app)
                .successor_provider_run_id(&settled_lease, "unrelated-run"),
            "unrelated-run",
            "a different request cannot reuse the completion"
        );
    }

    /// The provider was started again during a turn, for example for a new model, and the home saw
    /// that before the turn ended. From then on it asks about the newer run and must still get
    /// the ending, also when the provider is started once more before it asks again.
    #[test]
    fn a_home_that_followed_to_the_successor_run_gets_the_ending_of_the_turn() {
        for started_once_more in [false, true] {
            the_ending_reaches_a_home_that_names_a_successor(started_once_more);
        }
    }

    fn the_ending_reaches_a_home_that_names_a_successor(started_once_more: bool) {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .unwrap();
        let leased = RemoteLeaseRuntime::new(&mut app)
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
            .unwrap();
        let (admitted, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased.id, "go on after a new model", Vec::new())
            .unwrap();
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
        correlate_home_prompt(&mut app, &leased, &admitted, "home-prompt");
        // Ends the run that carries the turn and starts the next one, as a new model does.
        let start_again = |app: &mut crate::app::DaemonApp, from: &str, to: &str| {
            let mut ended = app.providers.get_run(from).unwrap();
            ended.mark_ended();
            app.providers_mut().insert_run_for_test(ended);
            let mut run = provider_run(
                to,
                &leased.backing_session_id,
                &leased.backing_agent_id,
                "managed-dev-stub",
                "managed-dev-stub",
                ProviderClientInterface::Chariox,
            );
            run.mark_running();
            app.providers_mut().insert_run_for_test(run);
        };
        start_again(&mut app, &admitted, "successor-run");
        let drain = |app: &mut crate::app::DaemonApp, run: &str| {
            let (_, event) = RemoteLeaseRuntime::new(app)
                .drain_leased_runtime_projection(&leased.id, run, false)
                .unwrap()
                .expect("the drain should answer");
            let RelayPeerEvent::LeasedRuntimeProjection {
                provider_run_id,
                completions,
                ..
            } = event;
            (provider_run_id, completions)
        };
        let (answered, completions) = drain(&mut app, &admitted);
        assert_eq!(
            answered, "successor-run",
            "the home learns of the newer run"
        );
        assert!(
            completions.is_empty(),
            "the turn still runs: {completions:?}"
        );

        let last = if started_once_more {
            start_again(&mut app, "successor-run", "third-run");
            "third-run"
        } else {
            "successor-run"
        };
        let settled = app
            .complete_active_prompt(
                &leased.backing_session_id,
                &leased.backing_agent_id,
                Some(last),
            )
            .unwrap();
        // The worker also observed the workspace when the turn began, on the admitted run.
        let began = crate::git_observer::GitTurnSnapshot {
            session_id: leased.backing_session_id.clone(),
            agent_id: leased.backing_agent_id.clone(),
            provider: "managed-dev-stub".to_string(),
            model: "managed-dev-stub".to_string(),
            provider_run_id: admitted.clone(),
            provider_session_id: None,
            prompt_id: settled.completed.id().to_string(),
            turn_id: settled.completed.id().to_string(),
            source_attachment_id: None,
            prompt_origin: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            started_at_ms: None,
            machine_id: None,
            prompt_summary: String::new(),
            repo_root: "/tmp/repo".to_string(),
            worktree_path: "/tmp/repo".to_string(),
            branch: None,
            head_sha: None,
            upstream_ref: None,
            ahead_count: None,
            status_fingerprint: String::new(),
            is_dirty: false,
            workspace_live_sync_tracked: false,
            workspace_live_sync_file_snapshots: Default::default(),
        };
        app.completed_git_turn_snapshot_store().record(
            crate::git_observer::CompletedGitTurnSnapshot::new(
                began.clone(),
                began,
                None,
                crate::session::unix_epoch_ms(),
            ),
        );
        let (answered, completions) = drain(&mut app, "successor-run");
        assert_eq!(answered, last);
        assert_eq!(completions.len(), 1, "{completions:?}");
        assert_eq!(
            completions[0].message_id,
            format!("prompt-complete:{}", settled.completed.id())
        );
        assert_eq!(
            completions[0].home_prompt_id.as_deref(),
            Some("home-prompt")
        );
    }

    #[test]
    fn row2076_settled_successor_follows_intermediate_relaunched_run_after_second_relaunch() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .unwrap();
        let leased = RemoteLeaseRuntime::new(&mut app)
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
            .unwrap();
        // An earlier ended run from before this turn must never be followed to this turn's replay.
        let mut earlier = provider_run(
            "earlier-turn-run",
            &leased.backing_session_id,
            &leased.backing_agent_id,
            "managed-dev-stub",
            "managed-dev-stub",
            ProviderClientInterface::Chariox,
        )
        .with_started_at_ms_for_test(1);
        earlier.mark_ended();
        app.providers_mut().insert_run_for_test(earlier);

        let (admitted, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased.id, "relaunch twice and replay", Vec::new())
            .unwrap();
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
        correlate_home_prompt(&mut app, &leased, &admitted, "home-prompt-2076");

        let start_again =
            |app: &mut crate::app::DaemonApp, from: &str, to: &str, started_at: u64| {
                let mut ended = app.providers.get_run(from).unwrap();
                ended.mark_ended();
                app.providers_mut().insert_run_for_test(ended);
                let mut run = provider_run(
                    to,
                    &leased.backing_session_id,
                    &leased.backing_agent_id,
                    "managed-dev-stub",
                    "managed-dev-stub",
                    ProviderClientInterface::Chariox,
                )
                .with_started_at_ms_for_test(started_at);
                run.mark_running();
                app.providers_mut().insert_run_for_test(run);
            };
        let admitted_started = app.providers.get_run(&admitted).unwrap().started_at_ms();
        start_again(
            &mut app,
            &admitted,
            "intermediate-run",
            admitted_started.saturating_add(1),
        );
        // Home follows to the intermediate run while the turn is still running.
        let (_, first_event) = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased.id, &admitted, false)
            .unwrap()
            .expect("first drain should introduce intermediate run");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run_id: first_run,
            ..
        } = first_event;
        assert_eq!(first_run, "intermediate-run");

        // Worker relaunches a second time and completes on the third run.
        start_again(
            &mut app,
            "intermediate-run",
            "third-run",
            admitted_started.saturating_add(2),
        );
        let settled = app
            .complete_active_prompt(
                &leased.backing_session_id,
                &leased.backing_agent_id,
                Some("third-run"),
            )
            .unwrap();
        // First completion drain clears active_home_prompt_id and caches replayable_completion
        // (simulating a reply lost on the wire before the home received it).
        let (_, drained) = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(
                &leased.id,
                "intermediate-run",
                false,
                true,
            )
            .unwrap()
            .expect("initial completion drain should answer for third-run");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run_id: drained_run,
            completions: initial_completions,
            ..
        } = drained;
        assert_eq!(drained_run, "third-run");
        assert_eq!(initial_completions.len(), 1);
        assert!(app
            .leased_agents
            .get(&leased.id)
            .unwrap()
            .active_home_prompt_id
            .is_none());

        // Home retries naming the intermediate run it already followed to.
        let (_, replayed) = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(
                &leased.id,
                "intermediate-run",
                false,
                true,
            )
            .unwrap()
            .expect("retry naming the intermediate run must still replay third-run");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run_id: replayed_run,
            completions: replayed_completions,
            ..
        } = replayed;
        assert_eq!(replayed_run, "third-run");
        assert_eq!(replayed_completions.len(), 1);
        assert_eq!(
            replayed_completions[0].message_id,
            format!("prompt-complete:{}", settled.completed.id())
        );
        assert_eq!(
            replayed_completions[0].home_prompt_id.as_deref(),
            Some("home-prompt-2076")
        );
        // Earlier-turn ended run must still not hijack this turn's replay.
        let settled_lease = app.leased_agents.get(&leased.id).unwrap().clone();
        assert_eq!(
            RemoteLeaseRuntime::new(&mut app)
                .successor_provider_run_id(&settled_lease, "earlier-turn-run"),
            "earlier-turn-run"
        );
    }

    /// After a provider sign-in the worker relaunches the provider and keeps the home turn on a
    /// successor run; a drain that still names the ended run answers for the successor.
    #[test]
    fn drain_of_an_ended_run_answers_for_its_successor_while_a_home_turn_is_active() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let new_run = |id: &str| {
            let mut run = provider_run(
                id,
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
                "managed-dev-stub",
                "managed-dev-stub",
                ProviderClientInterface::Chariox,
            );
            run.mark_running();
            run
        };
        let mut first = new_run("provider-run-first");
        app.providers_mut().insert_run_for_test(first.clone());
        first.mark_ended();
        app.providers_mut().insert_run_for_test(first.clone());
        app.providers_mut()
            .insert_run_for_test(new_run("provider-run-successor"));

        let drained_run_id = |app: &mut crate::app::DaemonApp| {
            let (_, event) = RemoteLeaseRuntime::new(app)
                .drain_leased_runtime_projection(&leased_agent.id, "provider-run-first", false)
                .expect("drain should succeed")
                .expect("the run state should be projected");
            let RelayPeerEvent::LeasedRuntimeProjection {
                provider_run_id, ..
            } = event;
            provider_run_id
        };
        assert_eq!(
            drained_run_id(&mut app),
            "provider-run-first",
            "without a home turn the requested run is answered as asked"
        );

        app.leased_agents
            .get_mut(&leased_agent.id)
            .unwrap()
            .active_home_prompt_id = Some("home-prompt-a".to_string());
        assert_eq!(drained_run_id(&mut app), "provider-run-successor");

        let mut successor = new_run("provider-run-successor");
        successor.mark_ended();
        app.providers_mut().insert_run_for_test(successor);
        assert_eq!(
            drained_run_id(&mut app),
            "provider-run-successor",
            "a successor that exited before the drain still answers for the home turn"
        );
    }

    #[test]
    fn row2840_following_a_successor_replays_the_same_unacknowledged_answer() {
        let (mut app, leased) = super::history_tests::worker_lease();
        let create = |id| {
            provider_run(
                id,
                &leased.backing_session_id,
                &leased.backing_agent_id,
                "managed-dev-stub",
                "managed-dev-stub",
                ProviderClientInterface::Chariox,
            )
        };
        let mut first = create("first");
        first.mark_ended();
        app.providers_mut().insert_run_for_test(first);
        let mut next = create("run");
        next.mark_running();
        app.providers_mut().insert_run_for_test(next);
        app.leased_agents
            .get_mut(&leased.id)
            .unwrap()
            .active_home_prompt_id = Some("home-a".into());
        super::history_tests::store_answer(&app, &leased, "saved by successor");
        let drain = |app: &mut crate::app::DaemonApp, run: &str| {
            RemoteLeaseRuntime::new(app)
                .drain_acknowledged_leased_runtime_projection(&leased.id, run, false, false, 0)
                .unwrap()
        };
        let initial = drain(&mut app, "first").unwrap();
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run_id,
            output_chunks,
            ..
        } = &initial.event;
        assert_eq!(provider_run_id, "run");
        assert_eq!(output_chunks.len(), 1);
        assert_eq!(output_chunks[0].bytes, b"saved by successor");
        for requested in ["run", "first"] {
            let replay = drain(&mut app, requested).expect("unacknowledged successor answer");
            assert_eq!(replay.sequence, initial.sequence);
            assert_eq!(
                serde_json::to_value(replay.event).unwrap(),
                serde_json::to_value(&initial.event).unwrap()
            );
        }
        assert!(drain(&mut app, "unrelated").is_none());
    }

    /// Two agents of one Room work here. A notice about one of them, such as its new model, belongs
    /// into its own transcript only; one that names no agent reaches both, as before.
    #[test]
    fn a_notice_about_one_leased_agent_reaches_only_that_agent() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let [changed, other] = ["agent-home-1", "agent-home-2"].map(|home_agent| {
            let lease = RemoteLeaseRuntime::new(&mut app)
                .create_execution_lease("home-kernel", "session-1", home_agent, false, "user-home")
                .unwrap();
            RemoteLeaseRuntime::new(&mut app)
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
                .unwrap()
        });
        assert_eq!(changed.backing_session_id, other.backing_session_id);
        let session = changed.backing_session_id.clone();
        let everyone = app.attachments.list_session_attachment_ids(&session);
        for leased in [&changed, &other] {
            assert!(everyone.contains(&leased.backing_attachment_id));
        }
        for (agent, text) in [
            (Some(changed.backing_agent_id.as_str()), "Model changed."),
            (None, "For the whole Room."),
        ] {
            app.record_notice_for_agent(&session, None, agent, everyone.clone(), text);
        }
        let notices = |app: &mut crate::app::DaemonApp,
                       leased: &crate::execution_lease::LeasedAgent| {
            let (_, event) = RemoteLeaseRuntime::new(app)
                .drain_leased_runtime_projection(&leased.id, "no-run", false)
                .unwrap()
                .expect("the notices should be projected");
            let RelayPeerEvent::LeasedRuntimeProjection { notices, .. } = event;
            notices
                .into_iter()
                .map(|notice| notice.message)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            notices(&mut app, &changed),
            ["Model changed.", "For the whole Room."]
        );
        assert_eq!(notices(&mut app, &other), ["For the whole Room."]);

        app.record_internal_notice_for_agent(
            &session,
            None,
            Some(changed.backing_agent_id.as_str()),
            everyone.clone(),
            "Internal worker bookkeeping.",
        );
        app.record_error_notice_for_agent(
            &session,
            None,
            Some(changed.backing_agent_id.as_str()),
            everyone,
            "Provider launch failed on worker.",
        );
        let (_, event) = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&changed.id, "no-run", false)
            .unwrap()
            .expect("non-internal worker notices should project");
        let RelayPeerEvent::LeasedRuntimeProjection {
            notices: drained, ..
        } = event;
        assert_eq!(
            drained,
            vec![crate::transport::relay_peer::RelayProjectedNotice::new(
                "Provider launch failed on worker.",
                crate::history::RuntimeNoticeKind::Error,
            )]
        );
    }

    fn install_pump_run(app: &mut crate::app::DaemonApp, leased: &LeasedAgent, id: &str) -> String {
        let mut run = provider_run(
            id,
            &leased.backing_session_id,
            &leased.backing_agent_id,
            "managed-dev-stub",
            "managed-dev-stub",
            ProviderClientInterface::Chariox,
        );
        run.mark_ended();
        app.providers_mut().insert_run_for_test(run);
        let cursor = format!(
            "{}:{}:{id}",
            leased.backing_session_id, leased.backing_agent_id
        );
        app.operational_history_store()
            .load_leased_projection_cursor(&cursor)
            .unwrap();
        let message = format!(
            "{}{id}",
            crate::transport::relay_peer::LEASED_NOTIFICATION_COMPLETION_PREFIX
        );
        app.terminal.record_assistant_message_completion(
            &leased.backing_session_id,
            id,
            Some(&leased.backing_agent_id),
            vec![leased.backing_attachment_id.clone()],
            &message,
            crate::session::unix_epoch_ms(),
        );
        cursor
    }

    #[test]
    fn row2840_pump_saves_answer_before_marking_notification() {
        let (mut app, leased) = super::history_tests::worker_lease();
        install_pump_run(&mut app, &leased, "run");
        super::history_tests::store_answer(&app, &leased, "answer");
        let disk = rusqlite::Connection::open(app.operational_history_store().path()).unwrap();
        disk.execute_batch(
            "CREATE TRIGGER reject_progress BEFORE INSERT ON leased_projection_cursors
            BEGIN SELECT RAISE(ABORT, 'no room for progress'); END;",
        )
        .unwrap();
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        assert!(runtime.pump_leased_runtime_projections().is_err());
        assert!(runtime
            .app
            .leased_agents
            .get(&leased.id)
            .unwrap()
            .projected_completion_keys
            .is_empty());
        disk.execute_batch("DROP TRIGGER reject_progress").unwrap();
        for expected in [1, 0] {
            let mut answers = 0;
            let mut ends = 0;
            for (_, event) in runtime.pump_leased_runtime_projections().unwrap() {
                let RelayPeerEvent::LeasedRuntimeProjection {
                    output_chunks,
                    completions,
                    ..
                } = event;
                answers += output_chunks
                    .iter()
                    .filter(|c| c.bytes == b"answer")
                    .count();
                ends += completions
                    .iter()
                    .filter(|c| c.is_notification_end())
                    .count();
            }
            assert_eq!((answers, ends), (expected, expected));
        }
    }

    #[test]
    fn row2840_a_second_broken_cursor_cannot_discard_the_first_agents_event() {
        let (mut app, _) = super::history_tests::worker_lease();
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        let lease = runtime
            .create_execution_lease("home", "session", "other", false, "user")
            .unwrap();
        runtime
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
            .unwrap();
        let agents = app.leased_agents.values().cloned().collect::<Vec<_>>();
        install_pump_run(&mut app, &agents[0], "first");
        let bad = install_pump_run(&mut app, &agents[1], "second");
        let disk = rusqlite::Connection::open(app.operational_history_store().path()).unwrap();
        disk.execute(
            "INSERT OR REPLACE INTO leased_projection_cursors VALUES (?1,'broken')",
            [&bad],
        )
        .unwrap();
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        for expected in [vec!["first"], vec!["second"], vec![]] {
            let mut runs = Vec::new();
            for (_, event) in runtime.pump_leased_runtime_projections().unwrap() {
                let RelayPeerEvent::LeasedRuntimeProjection {
                    provider_run_id,
                    completions,
                    ..
                } = event;
                for _ in completions.iter().filter(|c| c.is_notification_end()) {
                    runs.push(provider_run_id.clone());
                }
            }
            assert_eq!(runs, expected);
            if expected == ["first"] {
                disk.execute(
                    "DELETE FROM leased_projection_cursors WHERE projection_id = ?1",
                    [&bad],
                )
                .unwrap();
            }
        }
    }

    #[test]
    fn row2840_numbered_retry_cannot_relabel_another_runs_inputs() {
        let (mut app, leased) = super::history_tests::worker_lease();
        let bad = install_pump_run(&mut app, &leased, "first");
        let disk = rusqlite::Connection::open(app.operational_history_store().path()).unwrap();
        disk.execute(
            "INSERT OR REPLACE INTO leased_projection_cursors VALUES (?1,'broken')",
            [&bad],
        )
        .unwrap();
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        let mut drain = |run: &str| {
            runtime.drain_acknowledged_leased_runtime_projection(&leased.id, run, false, false, 0)
        };
        assert!(drain("first").is_err());
        disk.execute(
            "DELETE FROM leased_projection_cursors WHERE projection_id = ?1",
            [&bad],
        )
        .unwrap();
        assert!(drain("second").unwrap().is_none());
        let sent = drain("first").unwrap().unwrap();
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run_id,
            completions,
            ..
        } = sent.event;
        assert_eq!(provider_run_id, "first");
        assert_eq!(
            completions
                .iter()
                .filter(|c| c.is_notification_end())
                .count(),
            1
        );
    }

    #[test]
    fn row2840_the_unsolicited_pump_retries_its_own_broken_cursor() {
        let (mut app, leased) = super::history_tests::worker_lease();
        let mut run = provider_run(
            "pump-run",
            &leased.backing_session_id,
            &leased.backing_agent_id,
            "managed-dev-stub",
            "managed-dev-stub",
            ProviderClientInterface::Chariox,
        );
        run.mark_ended();
        app.providers_mut().insert_run_for_test(run);
        let id = format!(
            "{}:{}:pump-run",
            leased.backing_session_id, leased.backing_agent_id
        );
        let store = app.operational_history_store();
        store.load_leased_projection_cursor(&id).unwrap();
        let disk = rusqlite::Connection::open(store.path()).unwrap();
        disk.execute(
            "INSERT OR REPLACE INTO leased_projection_cursors VALUES (?1,'broken')",
            [&id],
        )
        .unwrap();
        let message = format!(
            "{}pump",
            crate::transport::relay_peer::LEASED_NOTIFICATION_COMPLETION_PREFIX
        );
        app.terminal.record_assistant_message_completion(
            &leased.backing_session_id,
            "pump-run",
            Some(&leased.backing_agent_id),
            vec![leased.backing_attachment_id.clone()],
            &message,
            crate::session::unix_epoch_ms(),
        );
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        let error = runtime.pump_leased_runtime_projections().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("decode leased projection cursor"),
            "{error}"
        );
        disk.execute(
            "DELETE FROM leased_projection_cursors WHERE projection_id = ?1",
            [&id],
        )
        .unwrap();
        for expected in [1, 0] {
            let sent = runtime.pump_leased_runtime_projections().unwrap();
            let copies = sent
                .into_iter()
                .flat_map(|(_, event)| {
                    let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = event;
                    completions
                })
                .filter(|end| end.message_id == message)
                .count();
            assert_eq!(copies, expected);
        }
    }

    #[test]
    fn provider_state_change_projects_without_terminal_records() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let mut run = provider_run(
            "provider-run-state-only",
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            "managed-dev-stub",
            "managed-dev-stub",
            ProviderClientInterface::Chariox,
        );
        run.mark_running();
        app.providers_mut().insert_run_for_test(run.clone());

        let first = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, run.id(), false)
            .expect("state-only projection should succeed")
            .expect("new provider state should be projected");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run,
            prompts,
            output_chunks,
            notices,
            completions,
            ..
        } = first.1;
        assert_eq!(
            provider_run.map(|provider_run| provider_run.state()),
            Some(crate::provider::ProviderRunState::Running)
        );
        assert!(prompts.is_empty());
        assert!(output_chunks.is_empty());
        assert!(notices.is_empty());
        assert!(completions.is_empty());

        assert!(RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, run.id(), false)
            .expect("unchanged provider state drain should succeed")
            .is_none());

        // An unsolicited snapshot can arrive before the home dispatch ACK and be
        // rejected by the run fence. Explicit recovery must still supply the
        // authoritative run even though the worker already drained that snapshot.
        let recovered = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(&leased_agent.id, run.id(), false, true)
            .expect("exact-run recovery should succeed")
            .expect("recovery must replay the current provider snapshot");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run,
            prompts,
            output_chunks,
            notices,
            completions,
            ..
        } = recovered.1;
        assert_eq!(
            provider_run.unwrap().state(),
            crate::provider::ProviderRunState::Running
        );
        assert!(prompts.is_empty());
        assert!(output_chunks.is_empty());
        assert!(notices.is_empty());
        assert!(completions.is_empty());
        assert!(RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, run.id(), false)
            .unwrap()
            .is_none());

        run.mark_parked();
        app.providers_mut().insert_run_for_test(run.clone());
        let parked = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, run.id(), false)
            .expect("parked state projection should succeed")
            .expect("changed provider state should be projected");
        let RelayPeerEvent::LeasedRuntimeProjection { provider_run, .. } = parked.1;
        assert_eq!(
            provider_run.map(|provider_run| provider_run.state()),
            Some(crate::provider::ProviderRunState::Parked)
        );
    }

    #[test]
    fn commentary_output_does_not_complete_an_explicit_codex_turn() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let (provider_run_id, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased_agent.id, "remote leased prompt\n", Vec::new())
            .expect("leased prompt should submit");
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
        app.leased_agents
            .get_mut(&leased_agent.id)
            .expect("leased agent should remain registered")
            .provider = "codex".to_string();
        app.terminal_mut().fan_out_output(
            &leased_agent.backing_session_id,
            &provider_run_id,
            Some(&leased_agent.backing_agent_id),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            Some("commentary-output".to_string()),
            vec![leased_agent.backing_attachment_id.clone()],
            b"Running the requested command.",
        );

        let first = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("commentary projection should succeed")
            .expect("commentary output should be projected");
        let RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            completions,
            ..
        } = first.1;
        assert_eq!(output_chunks.len(), 1);
        assert!(completions.is_empty());
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("active prompt should load")
            .is_some());
        let started_at_ms = RemoteLeaseRuntime::new(&mut app)
            .leased_agent_snapshot_for_test(&leased_agent.id)
            .and_then(|agent| agent.active_home_prompt_started_at_ms)
            .expect("active home prompt should remember its worker start time");

        let completed_at_ms = started_at_ms.saturating_add(1);
        app.terminal_mut().record_assistant_message_completion(
            &leased_agent.backing_session_id,
            &provider_run_id,
            Some(&leased_agent.backing_agent_id),
            vec![leased_agent.backing_attachment_id.clone()],
            "assistant-msg-explicit",
            completed_at_ms,
        );
        assert!(RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("explicit completion projection should succeed")
            .is_none());
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("active prompt should load")
            .is_some());

        app.complete_active_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            Some(&provider_run_id),
        )
        .expect("provider turn completion should settle the backing prompt");
        let settled = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(
                &leased_agent.id,
                &provider_run_id,
                false,
                true,
            )
            .expect("settled completion projection should succeed")
            .expect("provider turn completion should release the deferred message");
        let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = settled.1;
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].message_id, "assistant-msg-explicit");
        assert_eq!(completions[0].completed_at_ms, completed_at_ms);
    }

    #[test]
    fn native_terminal_frames_do_not_release_a_deferred_explicit_codex_completion() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let (provider_run_id, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased_agent.id, "remote leased prompt\n", Vec::new())
            .expect("leased prompt should submit");
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
        app.leased_agents
            .get_mut(&leased_agent.id)
            .expect("leased agent should remain registered")
            .provider = "codex".to_string();
        app.terminal_mut().fan_out_output(
            &leased_agent.backing_session_id,
            &provider_run_id,
            Some(&leased_agent.backing_agent_id),
            crate::terminal::TerminalOutputKind::ProviderTerminal,
            Some("native-terminal".to_string()),
            vec![leased_agent.backing_attachment_id.clone()],
            b"terminal paint only",
        );

        let terminal_frame = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("terminal frame projection should succeed")
            .expect("terminal frame should be projected");
        let RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            completions,
            ..
        } = terminal_frame.1;
        assert_eq!(output_chunks.len(), 1);
        assert_eq!(output_chunks[0].kind, TerminalOutputKind::ProviderTerminal);
        assert!(completions.is_empty());

        let completed_at_ms = RemoteLeaseRuntime::new(&mut app)
            .leased_agent_snapshot_for_test(&leased_agent.id)
            .and_then(|agent| agent.active_home_prompt_started_at_ms)
            .expect("active home prompt should remember its worker start time")
            .saturating_add(1);
        app.terminal_mut().record_assistant_message_completion(
            &leased_agent.backing_session_id,
            &provider_run_id,
            Some(&leased_agent.backing_agent_id),
            vec![leased_agent.backing_attachment_id.clone()],
            "assistant-msg-after-terminal-frame",
            completed_at_ms,
        );

        assert!(RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("completion after terminal frame should defer")
            .is_none());
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("active prompt should load")
            .is_some());

        app.terminal_mut().fan_out_output(
            &leased_agent.backing_session_id,
            &provider_run_id,
            Some(&leased_agent.backing_agent_id),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            Some("assistant-output".to_string()),
            vec![leased_agent.backing_attachment_id.clone()],
            b"Final answer.",
        );
        let transcript_output = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("transcript output projection should succeed")
            .expect("transcript output should project without settling the turn");
        let RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            completions,
            ..
        } = transcript_output.1;
        assert_eq!(output_chunks.len(), 1);
        assert_eq!(output_chunks[0].kind, TerminalOutputKind::ProviderOutput);
        assert!(completions.is_empty());
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("active prompt should load")
            .is_some());

        app.complete_active_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            Some(&provider_run_id),
        )
        .expect("provider turn completion should settle the backing prompt");
        let settled = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(
                &leased_agent.id,
                &provider_run_id,
                false,
                true,
            )
            .expect("settled completion projection should succeed")
            .expect("provider turn completion should release the deferred message");
        let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = settled.1;
        assert_eq!(completions.len(), 1);
        assert_eq!(
            completions[0].message_id,
            "assistant-msg-after-terminal-frame",
        );
    }

    #[test]
    fn explicit_completion_waits_for_first_projected_output() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let (provider_run_id, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased_agent.id, "remote leased prompt\n", Vec::new())
            .expect("leased prompt should submit");
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
        app.leased_agents
            .get_mut(&leased_agent.id)
            .expect("leased agent should remain registered")
            .provider = "codex".to_string();
        let completed_at_ms = RemoteLeaseRuntime::new(&mut app)
            .leased_agent_snapshot_for_test(&leased_agent.id)
            .and_then(|agent| agent.active_home_prompt_started_at_ms)
            .expect("active home prompt should remember its worker start time")
            .saturating_add(1);
        app.terminal_mut().record_assistant_message_completion(
            &leased_agent.backing_session_id,
            &provider_run_id,
            Some(&leased_agent.backing_agent_id),
            vec![leased_agent.backing_attachment_id.clone()],
            "assistant-msg-before-output",
            completed_at_ms,
        );

        let before_output = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("completion-only projection should succeed");
        let (_, projection) =
            before_output.expect("ACK should project the provider run before completion");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run,
            prompts,
            output_chunks,
            notices,
            completions,
            ..
        } = projection;
        assert_eq!(
            provider_run.as_ref().map(|run| run.id()),
            Some(provider_run_id.as_str())
        );
        assert!(prompts.is_empty());
        assert!(output_chunks.is_empty());
        assert!(notices.is_empty());
        assert!(completions.is_empty());
        assert!(RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("unchanged provider state should not bypass completion guards")
            .is_none());
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("active prompt should load")
            .is_some());

        app.terminal_mut().fan_out_output(
            &leased_agent.backing_session_id,
            &provider_run_id,
            Some(&leased_agent.backing_agent_id),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            Some("assistant-output".to_string()),
            vec![leased_agent.backing_attachment_id.clone()],
            b"CODEX_REMOTE_OUTPUT_OK",
        );
        let after_output = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("output projection should succeed")
            .expect("output should project without settling the turn");
        let RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            completions,
            ..
        } = after_output.1;
        assert_eq!(output_chunks.len(), 1);
        assert!(completions.is_empty());
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("active prompt should load")
            .is_some());

        app.complete_active_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            Some(&provider_run_id),
        )
        .expect("provider turn completion should settle the backing prompt");
        let settled = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(
                &leased_agent.id,
                &provider_run_id,
                false,
                true,
            )
            .expect("settled completion projection should succeed")
            .expect("provider turn completion should release the deferred message");
        let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = settled.1;
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].message_id, "assistant-msg-before-output");
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("active prompt should load")
            .is_none());
    }

    fn correlate_home_prompt(
        app: &mut crate::app::DaemonApp,
        leased: &crate::execution_lease::LeasedAgent,
        run: &str,
        home_prompt: &str,
    ) {
        let backing = app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased.backing_session_id,
                &leased.backing_agent_id,
            )
            .unwrap()
            .unwrap();
        RemoteLeaseRuntime::new(app)
            .begin_leased_prompt_receipt(&leased.id, home_prompt)
            .unwrap();
        let mut receipt = app
            .worker_prompt_receipts
            .get(&leased.id, home_prompt)
            .unwrap()
            .clone();
        receipt.backing_prompt_id = Some(backing.id().into());
        app.worker_prompt_receipts.persist(receipt).unwrap();
        RemoteLeaseRuntime::new(app)
            .update_leased_prompt_receipt(
                &leased.id,
                home_prompt,
                crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Accepted,
                Some(run),
            )
            .unwrap();
        app.leased_agents
            .get_mut(&leased.id)
            .unwrap()
            .active_home_prompt_id = Some(home_prompt.into());
    }

    pub fn reused_explicit_completion_run() -> (
        crate::app::DaemonApp,
        crate::execution_lease::LeasedAgent,
        String,
    ) {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let (provider_run_id, first_outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased_agent.id, "first remote prompt\n", Vec::new())
            .expect("first leased prompt should submit");
        let PromptSubmissionOutcome::Started {
            prompt: first_prompt,
        } = first_outcome
        else {
            panic!("the first leased prompt should start");
        };
        let usage = crate::provider::ModelTurnUsage {
            model: "gpt-6.2-sol".into(),
            tokens: crate::provider::ModelTokenCounts {
                input_tokens: 500,
                output_tokens: 200,
                cached_input_tokens: 300,
                cache_write_input_tokens: 0,
            },
        };
        app.operational_history_store()
            .save_model_usage(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
                first_prompt.id(),
                &provider_run_id,
                "codex",
                std::slice::from_ref(&usage),
            )
            .unwrap();
        app.leased_agents
            .get_mut(&leased_agent.id)
            .expect("leased agent should remain registered")
            .provider = "codex".to_string();
        correlate_home_prompt(&mut app, &leased_agent, &provider_run_id, "home-prompt-a");
        let first_completed_at_ms = RemoteLeaseRuntime::new(&mut app)
            .leased_agent_snapshot_for_test(&leased_agent.id)
            .and_then(|agent| agent.active_home_prompt_started_at_ms)
            .expect("first home prompt should remember its worker start time")
            .saturating_add(1);
        app.terminal_mut().record_assistant_message_completion(
            &leased_agent.backing_session_id,
            &provider_run_id,
            Some(&leased_agent.backing_agent_id),
            vec![leased_agent.backing_attachment_id.clone()],
            "first-assistant-complete",
            first_completed_at_ms,
        );
        app.terminal_mut().fan_out_output(
            &leased_agent.backing_session_id,
            &provider_run_id,
            Some(&leased_agent.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some("first-assistant-output".to_string()),
            vec![leased_agent.backing_attachment_id.clone()],
            b"FIRST_REMOTE_OUTPUT",
        );
        let first_projection = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("first projection should succeed")
            .expect("first output should project without settling the turn");
        let RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            completions,
            ..
        } = first_projection.1;
        assert_eq!(output_chunks.len(), 1);
        assert!(completions.is_empty());
        app.complete_active_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            Some(&provider_run_id),
        )
        .expect("first provider turn should settle");
        let first_settled = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(
                &leased_agent.id,
                &provider_run_id,
                false,
                true,
            )
            .expect("first completion projection should succeed")
            .expect("first provider turn should release its completion");
        let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = first_settled.1;
        assert_eq!(completions.len(), 1);
        assert_eq!(
            completions[0].home_prompt_id.as_deref(),
            Some("home-prompt-a")
        );
        assert_eq!(completions[0].model_usage, vec![usage]);

        // The Codex label above exercises only explicit-completion projection.
        // Admission must still use the actual stub run's execution profile.
        app.leased_agents
            .get_mut(&leased_agent.id)
            .unwrap()
            .provider = leased_agent.provider.clone();
        let (reused_provider_run_id, second_outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased_agent.id, "second remote prompt\n", Vec::new())
            .expect("second leased prompt should submit");
        assert!(matches!(
            second_outcome,
            PromptSubmissionOutcome::Started { .. }
        ));
        assert_eq!(reused_provider_run_id, provider_run_id);
        app.leased_agents
            .get_mut(&leased_agent.id)
            .unwrap()
            .provider = "codex".to_string();
        correlate_home_prompt(&mut app, &leased_agent, &provider_run_id, "home-prompt-b");
        (app, leased_agent, provider_run_id)
    }

    #[test]
    fn reused_provider_run_waits_for_output_from_each_home_prompt() {
        let (mut app, leased_agent, provider_run_id) = reused_explicit_completion_run();
        let second_completed_at_ms = RemoteLeaseRuntime::new(&mut app)
            .leased_agent_snapshot_for_test(&leased_agent.id)
            .and_then(|agent| agent.active_home_prompt_started_at_ms)
            .expect("second home prompt should remember its worker start time")
            .saturating_add(1);
        app.terminal_mut().record_assistant_message_completion(
            &leased_agent.backing_session_id,
            &provider_run_id,
            Some(&leased_agent.backing_agent_id),
            vec![leased_agent.backing_attachment_id.clone()],
            "second-assistant-complete",
            second_completed_at_ms,
        );

        let before_second_output = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("second completion-only projection should succeed");
        if let Some((_, RelayPeerEvent::LeasedRuntimeProjection { completions, .. })) =
            before_second_output
        {
            assert!(completions.is_empty());
        }
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("second active prompt should load")
            .is_some());
    }

    #[test]
    fn mp08_mp10_reused_run_projects_cancelled_prompt_without_provider_output() {
        let (mut app, leased_agent, provider_run_id) = reused_explicit_completion_run();
        let backing = app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .unwrap()
            .unwrap();
        assert_ne!(backing.id(), "home-prompt-b");
        let consumed = crate::provider::ProviderBackgroundNotification {
            tool_use_id: Some("consumed-background-call".into()),
            task_id: Some("native-background-task".into()),
        };
        app.durable_state_store()
            .record_provider_background_notifications(
                &provider_run_id,
                backing.id(),
                std::slice::from_ref(&consumed),
            )
            .unwrap();
        app.durable_state_store()
            .record_provider_background_notifications(
                &provider_run_id,
                "home-prompt-b",
                &[crate::provider::ProviderBackgroundNotification {
                    tool_use_id: Some("wrong-home-key".into()),
                    task_id: None,
                }],
            )
            .unwrap();
        let before_second_output = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("second completion-only projection should succeed");
        if let Some((_, RelayPeerEvent::LeasedRuntimeProjection { completions, .. })) =
            before_second_output
        {
            assert!(completions.is_empty());
        }
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("second active prompt should load")
            .is_some());

        app.prompt_owner_begin_cancelling_active_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        )
        .expect("second prompt should begin cancellation");
        let cancelled = app
            .finalize_active_prompt_cancellation(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
                Some(&provider_run_id),
            )
            .expect("official provider abort settlement should finalize the prompt");
        let projected = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(
                &leased_agent.id,
                &provider_run_id,
                false,
                true,
            )
            .expect("cancelled prompt projection should succeed")
            .expect("cancelled prompt should release a completion without provider output");
        let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = projected.1;
        assert_eq!(completions.len(), 1);
        assert!(
            completions[0].model_usage.is_empty(),
            "the second turn produced no counters even though its run was reused"
        );
        assert_eq!(completions[0].background_notifications, vec![consumed]);
        assert_eq!(
            completions[0].message_id,
            format!("prompt-complete:{}", cancelled.prompt.id())
        );
        let repeated = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("repeat cancellation projection should succeed");
        if let Some((_, RelayPeerEvent::LeasedRuntimeProjection { completions, .. })) = repeated {
            assert!(
                completions.is_empty(),
                "cancellation completion should project exactly once"
            );
        }
    }

    #[test]
    fn leased_final_output_followed_by_worker_settlement_completes_the_home_turn_once() {
        let (mut app, leased) = super::history_tests::worker_lease();
        let (run, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased.id, "reply once", Vec::new())
            .unwrap();
        let PromptSubmissionOutcome::Started { prompt } = outcome else {
            panic!("the worker should start the prompt");
        };
        let home = "remote-home-turn";
        correlate_home_prompt(&mut app, &leased, &run, home);
        app.terminal_mut().fan_out_output(
            &leased.backing_session_id,
            &run,
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some("answer".into()),
            vec![leased.backing_attachment_id.clone()],
            b"worker output",
        );
        let drain = |app: &mut crate::app::DaemonApp| {
            RemoteLeaseRuntime::new(app)
                .drain_leased_runtime_projection(&leased.id, &run, false)
                .unwrap()
        };
        let (
            _,
            RelayPeerEvent::LeasedRuntimeProjection {
                output_chunks,
                completions,
                ..
            },
        ) = drain(&mut app).expect("the home receives the output first");
        assert!(output_chunks
            .iter()
            .any(|chunk| chunk.bytes == b"worker output"));
        assert!(
            completions.is_empty(),
            "output alone must not end a live turn"
        );

        // The worker can settle between drains without another terminal message.
        app.prompt_owner_complete_active_prompt_only(
            &leased.backing_session_id,
            &leased.backing_agent_id,
        )
        .unwrap();
        let settled_at = crate::session::unix_epoch_ms();
        app.completed_git_turn_snapshot_store()
            .record_prompt_settlement(
                &leased.backing_session_id,
                &leased.backing_agent_id,
                &run,
                &prompt,
                settled_at,
                Some(prompt.created_at_ms()),
                crate::git_observer::CompletedTurnSettlementStatus::Completed,
            );
        let (_, RelayPeerEvent::LeasedRuntimeProjection { completions, .. }) =
            drain(&mut app).expect("the settled worker turn must reach home");
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].home_prompt_id.as_deref(), Some(home));
        assert_eq!(
            completions[0].message_id,
            format!("prompt-complete:{}", prompt.id())
        );
        assert_eq!(completions[0].completed_at_ms, settled_at);
        assert!(completions[0].failure.is_none());
        if let Some((_, RelayPeerEvent::LeasedRuntimeProjection { completions, .. })) =
            drain(&mut app)
        {
            assert!(
                completions.is_empty(),
                "a second drain must not settle the turn twice"
            );
        }
    }

    #[test]
    fn row_1850_an_answer_reaches_home_before_the_end_of_its_turn() {
        let (mut app, leased) = super::history_tests::worker_lease();
        let (run, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased.id, "answer fast", Vec::new())
            .unwrap();
        let PromptSubmissionOutcome::Started { prompt } = outcome else {
            panic!("the worker should start the prompt");
        };
        correlate_home_prompt(&mut app, &leased, &run, "home-turn");
        // The turn answers and ends while the home's request is being served.
        let (worker, worker_run) = (leased.clone(), run.clone());
        test_pause::meanwhile(move |app| {
            app.terminal_mut().fan_out_output(
                &worker.backing_session_id,
                &worker_run,
                Some(&worker.backing_agent_id),
                TerminalOutputKind::ProviderOutput,
                None,
                vec![worker.backing_attachment_id.clone()],
                b"the answer",
            );
            app.prompt_owner_complete_active_prompt_only(
                &worker.backing_session_id,
                &worker.backing_agent_id,
            )
            .unwrap();
            app.completed_git_turn_snapshot_store()
                .record_prompt_settlement(
                    &worker.backing_session_id,
                    &worker.backing_agent_id,
                    &worker_run,
                    &prompt,
                    crate::session::unix_epoch_ms(),
                    Some(prompt.created_at_ms()),
                    crate::git_observer::CompletedTurnSettlementStatus::Completed,
                );
        });
        let mut answer = Vec::new();
        for _ in 0..3 {
            let Some((
                _,
                RelayPeerEvent::LeasedRuntimeProjection {
                    output_chunks,
                    completions,
                    ..
                },
            )) = RemoteLeaseRuntime::new(&mut app)
                .drain_leased_runtime_projection(&leased.id, &run, false)
                .unwrap()
            else {
                continue;
            };
            answer.extend(output_chunks.into_iter().flat_map(|chunk| chunk.bytes));
            if let Some(completion) = completions.first() {
                assert_eq!(completion.home_prompt_id.as_deref(), Some("home-turn"));
                assert_eq!(
                    String::from_utf8_lossy(&answer),
                    "the answer",
                    "what comes after the end of a turn lands in the next one"
                );
                return;
            }
        }
        panic!("the end of the turn must reach home");
    }

    #[test]
    fn leased_completion_waits_for_the_scoped_settlement_record() {
        for provider in ["managed-dev-stub", "codex"] {
            let mut config = DaemonConfig::for_tests();
            config.accept_remote_leases = true;
            let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
            let lease = RemoteLeaseRuntime::new(&mut app)
                .create_execution_lease("home", "room", "agent", false, "owner")
                .unwrap();
            let leased = RemoteLeaseRuntime::new(&mut app)
                .create_leased_agent(
                    &lease.id,
                    "managed-dev-stub",
                    "default",
                    Some("default".into()),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
            let (run, outcome) = RemoteLeaseRuntime::new(&mut app)
                .submit_leased_prompt(&leased.id, "work that fails", Vec::new())
                .unwrap();
            let PromptSubmissionOutcome::Started { prompt } = outcome else {
                panic!("the leased prompt should start");
            };
            correlate_home_prompt(&mut app, &leased, &run, prompt.id());
            app.leased_agents.get_mut(&leased.id).unwrap().provider = provider.into();
            app.prompt_owner_complete_active_prompt_only(
                &leased.backing_session_id,
                &leased.backing_agent_id,
            )
            .unwrap();
            let at = crate::session::unix_epoch_ms();
            app.terminal_mut().record_assistant_message_completion(
                &leased.backing_session_id,
                &run,
                Some(&leased.backing_agent_id),
                vec![leased.backing_attachment_id.clone()],
                &format!("prompt-complete:{}", prompt.id()),
                at,
            );

            // A projection may have read its outcome snapshot before the settler
            // published it, then drained the newly published completion record.
            for recovery in [false, true] {
                let projection = RemoteLeaseRuntime::new(&mut app)
                    .drain_leased_runtime_projection_with_recovery(
                        &leased.id, &run, false, recovery,
                    )
                    .unwrap();
                if let Some((_, RelayPeerEvent::LeasedRuntimeProjection { completions, .. })) =
                    projection
                {
                    assert!(
                        completions.is_empty(),
                        "unsettled turn became success: {completions:?}"
                    );
                }
                assert_eq!(
                    app.leased_agents
                        .get(&leased.id)
                        .unwrap()
                        .active_home_prompt_id
                        .as_deref(),
                    Some(prompt.id()),
                    "the exact home turn remains pending"
                );
            }
            let termination = crate::provider::ProviderRunTermination::process_exit(137, at);
            let failure = termination.failure.clone().unwrap();
            app.completed_git_turn_snapshot_store()
                .record_prompt_settlement_with_termination(
                    &leased.backing_session_id,
                    &leased.backing_agent_id,
                    &run,
                    &prompt,
                    at,
                    Some(prompt.created_at_ms()),
                    crate::git_observer::CompletedTurnSettlementStatus::Failed,
                    Some(termination),
                    Some(failure),
                );
            let projection = RemoteLeaseRuntime::new(&mut app)
                .drain_leased_runtime_projection(&leased.id, &run, false)
                .unwrap()
                .expect("the recorded failure should project");
            let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = projection.1;
            assert_eq!(completions.len(), 1);
            assert_eq!(completions[0].home_prompt_id.as_deref(), Some(prompt.id()));
            assert_eq!(
                completions[0].failure.as_ref().unwrap().kind,
                crate::provider::TurnOutcomeKind::ProviderCrashed
            );
            assert!(completions[0]
                .provider_termination
                .as_ref()
                .unwrap()
                .reason
                .contains("137"));
            let repeated = RemoteLeaseRuntime::new(&mut app)
                .drain_leased_runtime_projection(&leased.id, &run, false)
                .unwrap();
            if let Some((_, RelayPeerEvent::LeasedRuntimeProjection { completions, .. })) = repeated
            {
                assert!(completions.is_empty(), "a recorded failure projects once");
            }
        }
    }

    #[test]
    fn provider_dispatch_failure_completes_a_leased_turn() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let (provider_run_id, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased_agent.id, "prompt with revoked auth\n", Vec::new())
            .expect("leased prompt should submit");
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
        app.providers_mut()
            .record_terminal_diagnostic(
                &provider_run_id,
                "Provider prompt dispatch failed: refresh token was revoked".to_string(),
            )
            .expect("provider failure should be recorded");
        app.prompt_owner_cancel_active_prompt_only(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        )
        .expect("failed prompt should be cancelled on the worker");

        let projection = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .expect("failed projection should succeed")
            .expect("failed prompt should produce a projection");
        let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = projection.1;
        assert_eq!(completions.len(), 1);
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("active prompt should load")
            .is_none());
    }

    #[test]
    fn native_prompt_keeps_home_attachment_provenance_in_worker_projection() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let provider_run = RemoteLeaseRuntime::new(&mut app)
            .launch_leased_native_provider_run(
                &leased_agent.id,
                "managed-dev-stub",
                "managed-dev-stub",
                "default",
                "default",
                None,
                None,
                None,
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .expect("native provider run should launch");
        let outcome = app
            .record_native_prompt_started_with_attachments(
                &leased_agent.backing_session_id,
                &leased_agent.backing_attachment_id,
                "home-native-attachment",
                &leased_agent.backing_agent_id,
                "native prompt from home TUI",
                Vec::new(),
            )
            .expect("native prompt should be recorded");
        let PromptSubmissionOutcome::Started {
            prompt: native_prompt,
        } = outcome
        else {
            panic!("native prompt should start");
        };
        let (_, context) = RemoteLeaseRuntime::new(&mut app)
            .native_interaction_context_for_backing_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
                provider_run.id(),
            )
            .expect("native turn should retain its home interaction context");
        assert_eq!(context.home_prompt_id.as_deref(), Some(native_prompt.id()));

        let projection = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, provider_run.id(), false)
            .expect("native prompt projection should succeed")
            .expect("native prompt should produce a projection");
        let RelayPeerEvent::LeasedRuntimeProjection { prompts, .. } = projection.1;
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].text, "native prompt from home TUI\n");
        assert_eq!(prompts[0].prompt_id, native_prompt.id());

        let worktree = crate::test_support::TestWorktree::new("native-worker-prompt-home");
        let (home, home_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                home.id(),
                "native-home",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .project_remote_native_prompt_started(
                home.id(),
                home_agent.id(),
                provider_run.id(),
                prompts[0].clone(),
            )
            .unwrap();
        assert_eq!(
            app.prompt_owner_active_prompt_for_agent(home.id(), home_agent.id())
                .unwrap()
                .unwrap()
                .id(),
            prompts[0].prompt_id
        );
    }

    #[test]
    fn claude_headless_and_structured_leased_runs_require_explicit_completion() {
        let headless = provider_run(
            "provider-run-headless-claude",
            "session-1",
            "agent-1",
            "claude",
            "claude-headless",
            ProviderClientInterface::Chariox,
        );
        let structured = provider_run(
            "provider-run-structured-claude",
            "session-1",
            "agent-1",
            "claude",
            "claude",
            ProviderClientInterface::Chariox,
        );
        assert!(leased_provider_requires_explicit_completion(
            "claude",
            Some(&headless),
        ));
        assert!(leased_provider_requires_explicit_completion(
            "claude",
            Some(&structured),
        ));
    }

    #[test]
    fn claude_native_tui_leased_runs_require_explicit_completion() {
        let run = provider_run(
            "provider-run-native-claude",
            "session-1",
            "agent-1",
            "claude",
            "claude",
            ProviderClientInterface::NativeTui,
        );
        assert!(crate::provider::provider_run_uses_claude_native_bridge(
            &run
        ));
        assert!(leased_provider_requires_explicit_completion(
            "claude",
            Some(&run),
        ));
    }

    /// A program that thinks in silence is not finished: only its own report ends the turn.
    #[test]
    fn antigravity_leased_runs_require_explicit_completion() {
        let run = provider_run(
            "provider-run-antigravity",
            "session-1",
            "agent-1",
            "antigravity",
            "antigravity",
            ProviderClientInterface::Chariox,
        );
        assert!(leased_provider_requires_explicit_completion(
            "antigravity",
            Some(&run),
        ));
    }

    #[test]
    fn claude_native_composer_output_does_not_complete_a_leased_prompt() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let mut provider_run = provider_run(
            "provider-run-native-claude",
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            "claude",
            "claude",
            ProviderClientInterface::NativeTui,
        );
        provider_run.mark_running();
        app.providers_mut()
            .insert_run_for_test(provider_run.clone());
        let outcome = app
            .record_native_prompt_started_with_attachments(
                &leased_agent.backing_session_id,
                &leased_agent.backing_attachment_id,
                "home-native-attachment",
                &leased_agent.backing_agent_id,
                "prompt waiting for Enter",
                Vec::new(),
            )
            .expect("native prompt should be recorded");
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
        app.terminal_mut().fan_out_output(
            &leased_agent.backing_session_id,
            provider_run.id(),
            Some(&leased_agent.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some("composer-redraw".to_string()),
            vec![leased_agent.backing_attachment_id.clone()],
            b"prompt waiting for Enter",
        );

        let projection = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, provider_run.id(), false)
            .expect("composer projection should succeed")
            .expect("composer output should be projected");
        let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = projection.1;
        assert!(completions.is_empty());
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("active prompt should load")
            .is_some());
    }

    #[test]
    fn claude_native_assistant_completion_waits_for_stop_and_replays_once() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let mut provider_run = provider_run(
            "provider-run-native-claude",
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            "claude",
            "claude-headless",
            ProviderClientInterface::NativeTui,
        );
        provider_run.mark_running();
        app.providers_mut()
            .insert_run_for_test(provider_run.clone());
        let outcome = app
            .record_native_prompt_started_with_attachments(
                &leased_agent.backing_session_id,
                &leased_agent.backing_attachment_id,
                "home-native-attachment",
                &leased_agent.backing_agent_id,
                "prompt remains active through assistant transcript updates",
                Vec::new(),
            )
            .expect("native prompt should be recorded");
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
        app.terminal_mut().fan_out_output(
            &leased_agent.backing_session_id,
            provider_run.id(),
            Some(&leased_agent.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some("assistant-output".to_string()),
            vec![leased_agent.backing_attachment_id.clone()],
            b"assistant output before Stop",
        );
        let completed_at_ms = crate::session::unix_epoch_ms();
        app.terminal_mut().record_assistant_message_completion(
            &leased_agent.backing_session_id,
            provider_run.id(),
            Some(&leased_agent.backing_agent_id),
            vec![leased_agent.backing_attachment_id.clone()],
            "claude-assistant-message",
            completed_at_ms,
        );
        crate::transport::flow_control::mark_prompt_completion_recorded(
            &mut app,
            provider_run.id(),
        );

        let before_stop = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, provider_run.id(), false)
            .expect("pre-Stop projection should succeed")
            .expect("assistant output should be projected");
        let RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            completions,
            ..
        } = before_stop.1;
        assert_eq!(output_chunks.len(), 1);
        assert!(completions.is_empty());
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("active prompt should load")
            .is_some());

        app.complete_active_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            Some(provider_run.id()),
        )
        .expect("authoritative Stop should complete the worker prompt");
        let after_stop = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, provider_run.id(), false)
            .expect("post-Stop projection should succeed")
            .expect("deferred assistant completion should be replayed");
        let RelayPeerEvent::LeasedRuntimeProjection { completions, .. } = after_stop.1;
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].message_id, "claude-assistant-message");
        assert_eq!(completions[0].completed_at_ms, completed_at_ms);

        let duplicate = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, provider_run.id(), false)
            .expect("duplicate projection check should succeed");
        assert!(duplicate.is_none());
    }

    #[test]
    fn detached_ordinary_queue_advances_without_stranding_workflow_prompts() {
        eprintln!("case detached_ordinary_queue_head_does_not_strand_following_workflow_prompt");
        assert_detached_ordinary_queue_advances(false);
        eprintln!(
            "case mp08_mp10_cancelled_turn_advances_detached_queue_without_stranding_workflow"
        );
        assert_detached_ordinary_queue_advances(true);
    }

    fn assert_detached_ordinary_queue_advances(cancel: bool) {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("default".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let (provider_run_id, active_outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased_agent.id, "active prompt", Vec::new())
            .expect("active leased prompt should submit");
        let active_prompt_id = match active_outcome {
            PromptSubmissionOutcome::Started { prompt } => prompt.id().to_string(),
            PromptSubmissionOutcome::Queued { .. } => {
                panic!("initial leased prompt should start")
            }
        };
        app.agents
            .bind_remote_execution(
                &leased_agent.backing_agent_id,
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".to_string(),
                    worker_machine_id: "worker-machine-1".to_string(),
                    execution_lease_id: lease.id.clone(),
                    leased_agent_id: leased_agent.id.clone(),
                    active_worker_provider_run_id: Some(provider_run_id.clone()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("home projection agent should bind to its remote worker");

        let detached_source = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                &leased_agent.backing_session_id,
                "detached-queue-source",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("temporary queue source should attach");
        let detached_prompt = PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            detached_source.id(),
            &leased_agent.backing_agent_id,
            "stale ordinary prompt",
            PromptStatus::Queued,
        );
        let PromptSubmissionOutcome::Queued {
            prompt: detached_prompt,
        } = app
            .prompt_owner_submit_prepared_prompt(
                &leased_agent.backing_session_id,
                detached_prompt,
                false,
            )
            .expect("ordinary prompt should queue behind the active turn")
        else {
            panic!("ordinary prompt should remain queued");
        };
        crate::app::KernelSessionService::new(&mut app)
            .detach(detached_source.id())
            .expect("queue source should detach while preserving its queued item");

        let workflow = app
            .sessions_mut()
            .create_workflow(
                &leased_agent.backing_session_id,
                Some("queued-follow-up".to_string()),
            )
            .expect("workflow should be created");
        let node = app
            .sessions_mut()
            .add_workflow_node(
                &leased_agent.backing_session_id,
                workflow.id(),
                &leased_agent.backing_agent_id,
            )
            .expect("workflow node should be created");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                &leased_agent.backing_session_id,
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("workflow endpoint should be created");
        let workflow_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                &leased_agent.backing_session_id,
                workflow.id(),
                endpoint.id(),
                Some("workflow prompt".to_string()),
            )
            .expect("workflow run should be created");
        let workflow_node_run_id = workflow_run.node_runs()[0].id().to_string();
        let workflow_delivery_token = format!("workflow-ack:{workflow_node_run_id}");
        app.sessions_mut()
            .prepare_workflow_turn(
                &leased_agent.backing_session_id,
                workflow_run.id(),
                &workflow_node_run_id,
                workflow_delivery_token,
                "workflow prompt".to_string(),
                None,
                None,
            )
            .expect("workflow turn should be prepared");
        app.sessions_mut()
            .start_workflow_node_run(
                &leased_agent.backing_session_id,
                workflow_run.id(),
                &workflow_node_run_id,
            )
            .expect("workflow node should start before queueing its turn");
        let PromptSubmissionOutcome::Queued {
            prompt: queued_workflow,
        } = app
            .prompt_owner_submit_workflow_prompt(
                &leased_agent.backing_session_id,
                &crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
                &leased_agent.backing_agent_id,
                workflow_run.id(),
                &workflow_node_run_id,
                "workflow prompt",
            )
            .expect("workflow prompt should queue behind the stale ordinary item")
        else {
            panic!("workflow prompt should remain queued");
        };
        assert_eq!(queued_workflow.workflow_run_id(), Some(workflow_run.id()));
        assert_eq!(
            app.prompt_owner_peek_next_queued_prompt(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("queue head should load")
            .expect("detached ordinary head should remain queued")
            .id(),
            detached_prompt.id(),
        );

        if cancel {
            app.prompt_owner_begin_cancelling_active_prompt(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .unwrap();
        }
        let projected = RemoteLeaseRuntime::new(&mut app)
            .project_remote_runtime_projection(
                crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel-1"),
                crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                    home_session_id: leased_agent.backing_session_id.to_string(),
                    home_agent_id: leased_agent.backing_agent_id.to_string(),
                    provider_run_id: provider_run_id.to_string(),
                    provider_run: None,
                    prompts: Vec::new(),
                    output_chunks: Vec::new(),
                    notices: Vec::new(),
                    completions: vec![RelayProjectedCompletion {
                        model_usage: Vec::new(),
                        background_notifications: Vec::new(),
                        failure: None,
                        message_id: "active-prompt-complete".to_string(),
                        completed_at_ms: crate::session::unix_epoch_ms(),
                        home_prompt_id: Some(active_prompt_id),
                        provider_termination: None,
                    }],
                },
            )
            .expect("completion should admit the detached ordinary head");

        assert_eq!(
            projected.completions[0].completed.status(),
            if cancel {
                PromptStatus::Cancelled
            } else {
                PromptStatus::Completed
            }
        );
        // Queued prompts outlive their source attachment, so the detached
        // ordinary head runs first and the workflow prompt waits behind it.
        let ordinary = projected.completions[0]
            .started_next
            .clone()
            .expect("detached ordinary head should be admitted instead of leaving the agent idle");
        assert_eq!(ordinary.prompt(), "stale ordinary prompt");
        assert_eq!(ordinary.workflow_run_id(), None);
        assert_eq!(
            projected.remote_dispatches.len(),
            1,
            "the ordinary head should hand off exactly one send"
        );
        assert_eq!(
            projected.remote_dispatches[0].dispatch.prompt_id,
            ordinary.id()
        );
        assert!(
            app.take_deferred_workflow_remote_prompt_dispatches()
                .is_empty(),
            "the ordinary send is returned to the caller, not deferred"
        );
        assert_eq!(
            app.prompt_owner_peek_next_queued_prompt(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("queue head should load after admission")
            .map(|prompt| prompt.id().to_string()),
            Some(queued_workflow.id().to_string()),
            "the workflow prompt must stay queued behind the ordinary turn"
        );

        // The worker acknowledges and then completes the ordinary turn; the
        // workflow prompt is promoted rather than stranded.
        app.agents
            .set_remote_execution_active_worker_provider_run_id(
                &leased_agent.backing_agent_id,
                Some(provider_run_id.clone()),
            )
            .expect("dispatch acknowledgement should bind the worker run");
        let projected = RemoteLeaseRuntime::new(&mut app)
            .project_remote_runtime_projection(
                crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel-1"),
                crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                    home_session_id: leased_agent.backing_session_id.to_string(),
                    home_agent_id: leased_agent.backing_agent_id.to_string(),
                    provider_run_id: provider_run_id.to_string(),
                    provider_run: None,
                    prompts: Vec::new(),
                    output_chunks: Vec::new(),
                    notices: Vec::new(),
                    completions: vec![RelayProjectedCompletion {
                        model_usage: Vec::new(),
                        background_notifications: Vec::new(),
                        failure: None,
                        message_id: "ordinary-prompt-complete".to_string(),
                        completed_at_ms: crate::session::unix_epoch_ms(),
                        home_prompt_id: Some(ordinary.id().to_string()),
                        provider_termination: None,
                    }],
                },
            )
            .expect("ordinary completion should advance the workflow");

        assert!(projected.remote_dispatches.is_empty());
        let started_next = projected.completions[0]
            .started_next
            .as_ref()
            .expect("workflow prompt should be activated instead of leaving the agent idle");
        assert_eq!(started_next.workflow_run_id(), Some(workflow_run.id()));
        assert_eq!(
            started_next.workflow_node_run_id(),
            Some(workflow_node_run_id.as_str())
        );
        assert_eq!(started_next.status(), PromptStatus::Running);
        let active = app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("active prompt should load")
            .expect("workflow prompt should own the active slot");
        assert_eq!(active.id(), started_next.id());
        assert_eq!(active.workflow_run_id(), Some(workflow_run.id()));
        assert_ne!(active.id(), detached_prompt.id());
        assert_eq!(
            app.prompt_owner_peek_next_queued_prompt(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("queue should load after promotion"),
            None,
            "neither the ordinary prompt nor the workflow prompt should remain queued"
        );

        let deferred = app.take_deferred_workflow_remote_prompt_dispatches();
        assert_eq!(
            deferred.len(),
            1,
            "workflow turn should enqueue exactly one send"
        );
        assert_eq!(deferred[0].prompt_id, active.id());
        assert_eq!(
            deferred[0]
                .workflow_context
                .as_ref()
                .map(|context| context.workflow_run_id.as_str()),
            Some(workflow_run.id())
        );
        assert!(
            app.take_deferred_workflow_remote_prompt_dispatches()
                .is_empty(),
            "dispatch should have only one durable post-lock handoff"
        );
    }
}

fn leased_tool_stream_key(leased: &LeasedAgent, run: &str, identity: &Option<String>) -> String {
    format!(
        "{}:{}:{run}:ProviderTool:{}",
        leased.backing_session_id,
        leased.backing_agent_id,
        serde_json::to_string(identity).expect("tool identity serializes")
    )
}

#[cfg(test)]
mod mp11_projection_admission_tests {
    use super::*;
    #[test]
    fn mp08_mp10_worker_completion_preserves_home_cancellation_settlement() {
        let mut app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new("home", "home"))
            .unwrap();
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".into(),
                    worker_machine_id: "worker-machine".into(),
                    execution_lease_id: "lease".into(),
                    leased_agent_id: "leased".into(),
                    active_worker_provider_run_id: Some("run".into()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "cancellation-test",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let prompt = PromptQueueItem::new(
            "cancelled-home-turn",
            attachment.id(),
            agent.id(),
            "research",
            PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .unwrap()
        else {
            panic!("first prompt must start");
        };
        app.prompt_owner_begin_cancelling_active_prompt(session.id(), agent.id())
            .unwrap();
        app.agents
            .set_remote_execution_active_worker_provider_run_id(agent.id(), Some("run".into()))
            .unwrap();
        crate::transport::flow_control::note_prompt_started(&mut app, "run");
        let projected = RemoteLeaseRuntime::new(&mut app)
            .project_remote_runtime_projection(
                crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel-1"),
                crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                    home_session_id: session.id().into(),
                    home_agent_id: agent.id().into(),
                    provider_run_id: "run".into(),
                    provider_run: None,
                    prompts: vec![],
                    output_chunks: vec![],
                    notices: vec![],
                    completions: vec![RelayProjectedCompletion {
                        model_usage: Vec::new(),
                        background_notifications: Vec::new(),
                        failure: None,
                        message_id: "prompt-complete:worker-turn".into(),
                        completed_at_ms: crate::session::unix_epoch_ms(),
                        home_prompt_id: Some(prompt.id().into()),
                        provider_termination: None,
                    }],
                },
            )
            .unwrap();
        assert_eq!(projected.completions.len(), 1);
        assert_eq!(
            projected.completions[0].completed.status(),
            PromptStatus::Cancelled
        );
        assert!(app
            .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
            .unwrap()
            .is_none());
        assert_eq!(
            app.completed_git_turn_snapshot_store()
                .latest_projection_for_agent(session.id(), agent.id())
                .unwrap()
                .settlement_status,
            crate::git_observer::CompletedTurnSettlementStatus::Cancelled
        );
    }

    /// Row 36 (g) on a lease: the worker's tool rows open and end a running tool of the home's
    /// admitted turn, which is what keeps a long leased tool from reading as a stalled provider.
    #[test]
    fn row36_a_leased_tool_row_is_a_running_tool_of_the_home_turn_until_it_ends() {
        let mut app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new("home", "home"))
            .unwrap();
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".into(),
                    worker_machine_id: "worker-machine".into(),
                    execution_lease_id: "lease".into(),
                    leased_agent_id: "leased".into(),
                    active_worker_provider_run_id: Some("run".into()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "leased-tool-test",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let project = |app: &mut crate::app::DaemonApp, status: &str| {
            RemoteLeaseRuntime::new(app)
                .project_remote_runtime_projection(
                    crate::runtime::relay_peer_authority::test_projection_authority(
                        "worker-kernel-1",
                    ),
                    crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                        home_session_id: session.id().into(),
                        home_agent_id: agent.id().into(),
                        provider_run_id: "run".into(),
                        provider_run: None,
                        prompts: vec![],
                        output_chunks: vec![
                            crate::transport::relay_peer::RelayProjectedOutputChunk {
                                kind: crate::terminal::TerminalOutputKind::ProviderTool,
                                merge_key: Some("long-build".into()),
                                bytes: serde_json::to_vec(&serde_json::json!({
                                    "id": "long-build", "tool": "Bash", "status": status,
                                }))
                                .unwrap(),
                            },
                        ],
                        notices: vec![],
                        completions: vec![],
                    },
                )
                .unwrap();
        };
        let run = crate::provider::projected_leased_provider_run_id("leased", "run");
        let running = |app: &crate::app::DaemonApp| {
            app.prompt_activity
                .read()
                .get(&run)
                .and_then(crate::app::ActivePromptState::running_tool)
        };
        // No admitted home turn: a late row opens nothing.
        project(&mut app, "running");
        assert_eq!(running(&app), None);

        let prompt = PromptQueueItem::new(
            "leased-home-turn",
            attachment.id(),
            agent.id(),
            "build it",
            PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { .. } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .unwrap()
        else {
            panic!("the prompt must start");
        };
        let before = crate::session::unix_epoch_ms();
        project(&mut app, "running");
        let (tool, since) = running(&app).expect("the leased tool runs in the home turn");
        assert_eq!(tool, "Bash");
        assert!(since >= before);
        // A later update of the same tool keeps its start.
        project(&mut app, "running");
        assert_eq!(running(&app), Some(("Bash".to_owned(), since)));
        project(&mut app, "completed");
        assert_eq!(running(&app), None);
    }

    #[test]
    fn row2252_leased_ephemeral_background_tool_stays_active_until_provider_progress() {
        let mut app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new("home", "home"))
            .unwrap();
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".into(),
                    worker_machine_id: "worker-machine".into(),
                    execution_lease_id: "lease".into(),
                    leased_agent_id: "leased".into(),
                    active_worker_provider_run_id: Some("run".into()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "leased-bg-test",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let prompt = PromptQueueItem::new(
            "leased-home-turn-2252",
            attachment.id(),
            agent.id(),
            "run long build",
            PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { .. } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .unwrap()
        else {
            panic!("the prompt must start");
        };
        let run = crate::provider::projected_leased_provider_run_id("leased", "run");
        let started_at_ms = 1_798_280_000_000_u64;
        let project_chunks =
            |app: &mut crate::app::DaemonApp,
             chunks: Vec<crate::transport::relay_peer::RelayProjectedOutputChunk>| {
                RemoteLeaseRuntime::new(app)
                    .project_remote_runtime_projection(
                        crate::runtime::relay_peer_authority::test_projection_authority(
                            "worker-kernel-1",
                        ),
                        crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                            home_session_id: session.id().into(),
                            home_agent_id: agent.id().into(),
                            provider_run_id: "run".into(),
                            provider_run: None,
                            prompts: vec![],
                            output_chunks: chunks,
                            notices: vec![],
                            completions: vec![],
                        },
                    )
                    .unwrap();
            };

        // Worker projects an Antigravity continuation-paused background run_command.
        project_chunks(
            &mut app,
            vec![crate::transport::relay_peer::RelayProjectedOutputChunk {
                kind: crate::terminal::TerminalOutputKind::ProviderTool,
                merge_key: Some("antigravity-tool:call_build_2252".into()),
                bytes: serde_json::to_vec(&serde_json::json!({
                    "id": "call_build_2252",
                    "tool": "run_command",
                    "status": "completed",
                    "background": true,
                    "ephemeral_background": true,
                    "started_at_ms": started_at_ms,
                    "finished_at_ms": null,
                }))
                .unwrap(),
            }],
        );
        assert_eq!(
            app.prompt_activity
                .read()
                .get(&run)
                .and_then(crate::app::ActivePromptState::running_tool),
            Some(("run_command".to_owned(), started_at_ms)),
            "home kernel must treat projected Antigravity background command as running_tool"
        );

        // Once the worker streams new assistant text, home clears ephemeral background tools.
        project_chunks(
            &mut app,
            vec![crate::transport::relay_peer::RelayProjectedOutputChunk {
                kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                merge_key: None,
                bytes: b"Build finished, continuing.".to_vec(),
            }],
        );
        assert_eq!(
            app.prompt_activity
                .read()
                .get(&run)
                .and_then(crate::app::ActivePromptState::running_tool),
            None,
            "home kernel must clear ephemeral background tools when leased assistant output resumes"
        );
    }

    #[test]
    fn mp11_projection_requires_exact_source_session_and_retained_lease() {
        let mut app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new("home", "home"))
            .unwrap();
        let (foreign_session, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "foreign", "foreign",
            ))
            .unwrap();
        let binding = crate::agent::RemoteAgentBinding {
            worker_kernel_id: "worker-kernel-1".into(),
            worker_machine_id: "worker-machine".into(),
            execution_lease_id: "lease".into(),
            leased_agent_id: "leased".into(),
            active_worker_provider_run_id: Some("run".into()),
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        };
        app.agents
            .bind_remote_execution(agent.id(), binding.clone())
            .unwrap();
        let project = |app: &mut crate::app::DaemonApp, authority, session_id: &str| {
            RemoteLeaseRuntime::new(app)
                .project_remote_runtime_projection(
                    authority,
                    crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                        home_session_id: session_id.to_string(),
                        home_agent_id: agent.id().to_string(),
                        provider_run_id: "run".to_string(),
                        provider_run: None,
                        prompts: vec![],
                        output_chunks: vec![],
                        notices: vec![],
                        completions: vec![],
                    },
                )
                .unwrap()
                .accepted
        };
        let good =
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel-1");
        assert!(project(&mut app, good.clone(), session.id()));
        let wrong =
            crate::runtime::relay_peer_authority::test_projection_authority("unrelated-peer");
        assert!(!project(&mut app, wrong, session.id()));
        let mut wrong_key = good.clone();
        wrong_key.peer.public_key = "wrong-key".into();
        wrong_key.peer.sender_bound = false;
        assert!(!project(&mut app, wrong_key, session.id()));
        assert!(!project(&mut app, good.clone(), foreign_session.id()));
        let mut retained = good;
        retained.expected_binding = Some(binding.clone());
        let mut replacement = binding;
        replacement.execution_lease_id = "replacement-lease".into();
        app.agents
            .bind_remote_execution(agent.id(), replacement)
            .unwrap();
        assert!(
            !project(&mut app, retained, session.id()),
            "a drained old lease projected after rebind"
        );
    }

    #[test]
    fn mp11_projection_rejects_local_agent_before_any_side_effect() {
        let mut app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "mp11-local",
                "mp11-local",
            ))
            .unwrap();
        let outcome = RemoteLeaseRuntime::new(&mut app)
            .project_remote_runtime_projection(
                crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel-1"),
                crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                    home_session_id: session.id().to_string(),
                    home_agent_id: agent.id().to_string(),
                    provider_run_id: "foreign-run".to_string(),
                    provider_run: None,
                    prompts: Vec::new(),
                    output_chunks: Vec::new(),
                    notices: vec![crate::transport::relay_peer::RelayProjectedNotice::status(
                        "foreign-notice",
                    )],
                    completions: Vec::new(),
                },
            )
            .unwrap();
        assert!(
            !outcome.accepted,
            "a local agent accepted a remote projection"
        );
    }
}
