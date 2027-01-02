// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Acknowledged delivery of a leased agent's runtime projection to its home.
//!
//! A drain consumes the worker's output records, so a reply lost on the way to the
//! home (a relay writer closing at reconnect, a home timeout) would lose that output.
//! The drained projection therefore stays here, numbered, until the home's next drain
//! acknowledges its number; until then every drain answers with the same projection.
use std::collections::BTreeSet;

use crate::error::DaemonError;
use crate::history::leased_projection::{
    LeasedProjectionCursor, ProjectedHistoryKeys, ProjectedToolState,
};
use crate::history::OperationalHistoryStore;
use crate::terminal::TerminalOutputRecord;
use crate::transport::relay_peer::RelayPeerEvent;

use super::RemoteLeaseRuntime;

fn is_zero(value: &u64) -> bool {
    *value == 0
}

// A hot reload hands it over with its leased agent, and durable operational history keeps it
// across ordinary worker restarts so an unacknowledged projection is never lost on the wire.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct LeasedProjectionDelivery {
    last_sequence: u64,
    unacknowledged: Option<RetainedProjection>,
    /// History sequences of answer rows sent home from history before their live record came.
    /// A row is stored first and goes out live after that, so a drain can fall between the two.
    #[serde(default)]
    rows_sent_from_history: BTreeSet<u64>,
    /// Completion keys already emitted for this leased agent, persisted across ordinary restarts.
    #[serde(default)]
    projected_completion_keys: BTreeSet<String>,
    /// History committed sequence when this leased agent was created, so a later agent joining a
    /// shared backing Room never replays older Room-wide notices from before it existed.
    #[serde(default, skip_serializing_if = "is_zero")]
    notice_floor_committed_sequence: u64,
    /// Operational-history sequences of notices already projected for this leased agent.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    projected_notice_sequences: BTreeSet<u64>,
}

impl LeasedProjectionDelivery {
    pub fn row_sent_from_history(&mut self, sequence: u64) {
        self.rows_sent_from_history.insert(sequence);
    }

    pub fn notice_floor_committed_sequence(&self) -> u64 {
        self.notice_floor_committed_sequence
    }

    pub fn set_notice_floor_committed_sequence(&mut self, committed_sequence: u64) {
        self.notice_floor_committed_sequence =
            self.notice_floor_committed_sequence.max(committed_sequence);
    }

    pub fn note_projected_notice(&mut self, sequence: u64) {
        self.projected_notice_sequences.insert(sequence);
    }

    pub fn is_notice_projected(&self, sequence: u64) -> bool {
        self.projected_notice_sequences.contains(&sequence)
    }

    pub fn note_projected_completion(&mut self, completion_key: &str) {
        self.projected_completion_keys
            .insert(completion_key.to_string());
    }

    pub fn is_completion_projected(&self, completion_key: &str) -> bool {
        self.projected_completion_keys.contains(completion_key)
    }

    pub fn has_unacknowledged_for_run(&self, provider_run_id: &str) -> bool {
        self.unacknowledged
            .as_ref()
            .is_some_and(|retained| retained.matches_run(provider_run_id))
    }

    pub(super) fn sanitized_for_durable_storage(&self) -> Self {
        let mut copy = self.clone();
        if let Some(retained) = copy.unacknowledged.as_mut() {
            let RelayPeerEvent::LeasedRuntimeProjection { provider_run, .. } = &mut retained.event;
            if let Some(run) = provider_run.as_mut() {
                *run = run.sanitize_for_durable_projection();
            }
        }
        copy
    }

    /// Takes the rows already sent from history out of a live record. False when nothing is left.
    pub fn keep_unsent_rows(&mut self, record: &mut TerminalOutputRecord) -> bool {
        let Some(first) = record.sequence else {
            return true;
        };
        if record.sequence_byte_lengths.is_empty() {
            return !self.rows_sent_from_history.remove(&first);
        }
        let mut unsent = Vec::with_capacity(record.bytes.len());
        let mut start = 0;
        for (sequence, length) in (first..).zip(&record.sequence_byte_lengths) {
            let end = start + length;
            if !self.rows_sent_from_history.remove(&sequence) {
                unsent.extend_from_slice(&record.bytes[start..end]);
            }
            start = end;
        }
        record.bytes = unsent;
        !record.bytes.is_empty()
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct RetainedProjection {
    sequence: u64,
    provider_run_id: String,
    event: RelayPeerEvent,
}

impl RetainedProjection {
    fn matches_run(&self, requested: &str) -> bool {
        // The home can follow the verified successor before saving this
        // reply. Both identities are frozen with the original delivery.
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run_id, ..
        } = &self.event;
        self.provider_run_id == requested || provider_run_id == requested
    }
}

#[derive(Debug)]
pub struct DrainedLeasedProjection {
    pub event: RelayPeerEvent,
    /// The home acknowledges this number before the next projection is drained.
    pub sequence: u64,
}

pub(super) struct ProjectionProgress {
    pub projection_id: String,
    pub cursor: LeasedProjectionCursor,
    pub pending_keys: Vec<String>,
    pub history_keys: Vec<ProjectedHistoryKeys>,
    pub tool_states: Vec<ProjectedToolState>,
}

impl ProjectionProgress {
    pub(super) fn commit(
        &self,
        store: &OperationalHistoryStore,
        delivery: Option<(&str, &str)>,
    ) -> Result<(), DaemonError> {
        store.commit_live_projection(
            &self.projection_id,
            &self.cursor,
            &self.pending_keys,
            &self.history_keys,
            &self.tool_states,
            delivery,
        )
    }
}

pub(super) struct LiveProjection {
    pub target: String,
    pub event: RelayPeerEvent,
    pub sequence: u64,
}

/// Live publications already made for this delivery. Numbered retries also
/// use the same history event IDs after restart. An unsolicited relay event
/// has no delivery number, so only retain its exact input while a write fails.
pub(in crate::app) struct HomeOutput {
    pub run: String,
    pub sequence: Option<u64>,
    pub unnumbered: Vec<crate::transport::relay_peer::RelayProjectedOutputChunk>,
    pub key: String,
    pub published: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProjectionPath {
    Pump,
    Acknowledged,
}

/// Retain the destructive terminal reads until all fallible projection reads succeed.
pub(in crate::app) struct ProjectionInputs {
    pub(super) path: ProjectionPath,
    pub(super) run: String,
    pub output: Vec<TerminalOutputRecord>,
    pub ends: Option<Vec<crate::terminal::AssistantMessageCompletionRecord>>,
    pub output_drained: bool,
    pub notices: Option<Vec<(Option<u64>, crate::terminal::RuntimeNoticeRecord)>>,
}

#[derive(Default)]
pub(super) struct ProjectionMarks {
    pub ends: Vec<String>,
    pub prompts: Vec<String>,
    pub provider: Option<(String, crate::provider::ProviderRunState)>,
    pub replay: Option<crate::execution_lease::LeasedCompletionReplay>,
    pub completed: Option<(String, Option<String>)>,
}

/// Frozen before the first write. Even the unsolicited pump must return this
/// exact event after a failed save, without re-reading a changing provider.
pub(in crate::app) struct PendingDelivery {
    pub(super) run: String,
    pub(super) progress: Option<ProjectionProgress>,
    pub(super) delivery: LeasedProjectionDelivery,
    pub(super) marks: ProjectionMarks,
    pub(super) outbound: Option<LiveProjection>,
}

impl RemoteLeaseRuntime<'_> {
    pub fn projection_delivery(
        &mut self,
        leased_agent_id: &str,
    ) -> Result<&mut LeasedProjectionDelivery, DaemonError> {
        // A failed read cannot be treated as an empty delivery. Its cursor may
        // already be past the retained answer.
        let store = self.app.operational_history_store();
        Ok(
            match self
                .app
                .leased_projection_deliveries
                .entry(leased_agent_id.to_owned())
            {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let loaded = store
                        .load_leased_projection_delivery(leased_agent_id)?
                        .map(|json| serde_json::from_str(&json))
                        .transpose()
                        .map_err(|error| DaemonError::LocalTransport {
                            operation: "read leased projection delivery",
                            message: error.to_string(),
                        })?
                        .unwrap_or_default();
                    entry.insert(loaded)
                }
            },
        )
    }

    /// Reuse the ordinary delivery acknowledgement without consuming another batch.
    pub fn acknowledge_leased_runtime_projection(
        &mut self,
        leased_agent_id: &str,
        acknowledged: u64,
    ) -> Result<(), DaemonError> {
        // Never retire an older delivery under a staged numbered batch or commit
        // a batch here without its original requester to receive it. An unnumbered
        // Pump batch (sequence == 0) does not write delivery state and must not block ack.
        if self
            .app
            .pending_leased_deliveries
            .get(leased_agent_id)
            .is_some_and(|pending| pending.outbound.as_ref().is_some_and(|o| o.sequence != 0))
        {
            return Ok(());
        }
        let delivery = self.projection_delivery(leased_agent_id)?;
        if delivery
            .unacknowledged
            .as_ref()
            .is_some_and(|retained| retained.sequence <= acknowledged)
        {
            let mut next = delivery.clone();
            next.last_sequence = next.last_sequence.max(acknowledged);
            next.unacknowledged = None;
            let json =
                serde_json::to_string(&next).map_err(|error| DaemonError::LocalTransport {
                    operation: "encode leased projection acknowledgement",
                    message: error.to_string(),
                })?;
            self.app
                .operational_history_store()
                .save_leased_projection_delivery(leased_agent_id, &json)?;
            self.app
                .leased_projection_deliveries
                .insert(leased_agent_id.to_owned(), next);
        } else {
            delivery.last_sequence = delivery.last_sequence.max(acknowledged);
        }
        Ok(())
    }

    /// `acknowledged` is the last sequence the home applied for this leased agent.
    pub fn drain_acknowledged_leased_runtime_projection(
        &mut self,
        leased_agent_id: &str,
        provider_run_id: &str,
        pump_output: bool,
        replay_settled_completion: bool,
        acknowledged: u64,
    ) -> Result<Option<DrainedLeasedProjection>, DaemonError> {
        let has_pending_ack_for_run = self
            .app
            .pending_projection_inputs
            .get(&(leased_agent_id.to_owned(), provider_run_id.to_owned()))
            .is_some_and(|inputs| inputs.path == ProjectionPath::Acknowledged)
            || self
                .app
                .leased_agents
                .get(leased_agent_id)
                .cloned()
                .is_some_and(|agent| {
                    let successor = self.successor_provider_run_id(&agent, provider_run_id);
                    self.app
                        .pending_projection_inputs
                        .get(&(leased_agent_id.to_owned(), successor))
                        .is_some_and(|inputs| inputs.path == ProjectionPath::Acknowledged)
                });
        if has_pending_ack_for_run {
            return self.drain_numbered_live(
                leased_agent_id,
                provider_run_id,
                pump_output,
                replay_settled_completion,
            );
        }
        self.acknowledge_leased_runtime_projection(leased_agent_id, acknowledged)?;
        let retained = self
            .app
            .leased_projection_deliveries
            .get(leased_agent_id)
            .and_then(|delivery| delivery.unacknowledged.clone());
        // A projection of another run is from a turn the home has already settled
        // without it; the home only applies projections for the run it asks about
        // (or a verified successor run of a finished turn after worker restart).
        if let Some(retained) = retained {
            let matches_run = retained.matches_run(provider_run_id)
                || (!self.app.leased_agents.contains_key(leased_agent_id)
                    && self
                        .retained_unacknowledged_matches_finished_run(
                            leased_agent_id,
                            provider_run_id,
                            &retained.provider_run_id,
                        )
                        .unwrap_or(false));
            if matches_run {
                return Ok(Some(DrainedLeasedProjection {
                    event: retained.event,
                    sequence: retained.sequence,
                }));
            }
        }
        if !self.app.leased_agents.contains_key(leased_agent_id) {
            return self.drain_acknowledged_finished_leased_turn_after_restart(
                leased_agent_id,
                provider_run_id,
                replay_settled_completion,
            );
        }
        self.drain_numbered_live(
            leased_agent_id,
            provider_run_id,
            pump_output,
            replay_settled_completion,
        )
    }

    fn drain_numbered_live(
        &mut self,
        id: &str,
        run: &str,
        pump: bool,
        replay: bool,
    ) -> Result<Option<DrainedLeasedProjection>, DaemonError> {
        Ok(self
            .prepare_live_projection(id, run, pump, replay, ProjectionPath::Acknowledged)?
            .map(|batch| DrainedLeasedProjection {
                event: batch.event,
                sequence: batch.sequence,
            }))
    }

    pub(super) fn save_live_projection(
        &mut self,
        id: &str,
        requested: &str,
        path: ProjectionPath,
        mut batch: PendingDelivery,
    ) -> Result<Option<LiveProjection>, DaemonError> {
        if path == ProjectionPath::Acknowledged {
            if let Some(outbound) = &mut batch.outbound {
                batch.delivery.last_sequence += 1;
                outbound.sequence = batch.delivery.last_sequence;
                batch.delivery.unacknowledged = Some(RetainedProjection {
                    sequence: outbound.sequence,
                    provider_run_id: requested.to_owned(),
                    event: outbound.event.clone(),
                });
            }
        }
        self.app
            .pending_leased_deliveries
            .insert(id.to_owned(), batch);
        self.commit_pending_delivery(id)
    }

    pub(super) fn commit_pending_delivery(
        &mut self,
        id: &str,
    ) -> Result<Option<LiveProjection>, DaemonError> {
        let pending = self
            .app
            .pending_leased_deliveries
            .get(id)
            .expect("prepared batch");
        let json = pending
            .outbound
            .as_ref()
            .filter(|event| event.sequence != 0)
            .map(|_| serde_json::to_string(&pending.delivery.sanitized_for_durable_storage()))
            .transpose()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "encode leased projection delivery",
                message: error.to_string(),
            })?;
        let store = self.app.operational_history_store();
        match (&pending.progress, json.as_deref()) {
            (Some(progress), json) => progress.commit(&store, json.map(|s| (id, s)))?,
            (None, Some(json)) => store.save_leased_projection_delivery(id, json)?,
            (None, None) => (),
        }
        // No fallible operation below the commit. Publish only the affected
        // fields so a new prompt admitted during a disk failure stays active.
        let pending = self
            .app
            .pending_leased_deliveries
            .remove(id)
            .expect("pending until commit");
        let marks = pending.marks;
        if let Some(agent) = self.app.leased_agents.get_mut(id) {
            agent.projected_output_history_keys.clear();
            for key in marks.ends {
                if !agent.projected_completion_keys.contains(&key) {
                    agent.projected_completion_keys.push(key);
                }
            }
            for key in marks.prompts {
                if !agent.projected_prompt_ids.contains(&key) {
                    agent.projected_prompt_ids.push(key);
                }
            }
            if marks.provider.is_some() {
                agent.projected_provider_run = marks.provider;
            }
            if marks.replay.is_some() {
                agent.replayable_completion = marks.replay;
            }
            if let Some((run, home)) = marks.completed {
                if agent.active_home_prompt_id == home {
                    agent.active_home_prompt_id = None;
                    agent.active_home_prompt_started_at_ms = None;
                    agent.active_home_prompt_promoted_at_ms = None;
                    agent.applied_home_steer_ids.clear();
                }
                self.app.leased_workflow_turns.retain(|_, binding| {
                    binding.leased_agent_id != id
                        || binding.provider_run_id != run
                        || home
                            .as_deref()
                            .is_some_and(|completed| binding.home_prompt_id != completed)
                });
            }
        }
        let committed_run = pending.run;
        let mut committed_delivery = pending.delivery;
        if json.is_none() {
            // An unnumbered Pump or empty commit did not write delivery state to SQLite;
            // preserve any acknowledgement applied while this batch was frozen.
            if let Some(live) = self.app.leased_projection_deliveries.get(id) {
                committed_delivery.last_sequence =
                    committed_delivery.last_sequence.max(live.last_sequence);
                committed_delivery.unacknowledged = live.unacknowledged.clone();
            }
        }
        self.app
            .leased_projection_deliveries
            .insert(id.to_owned(), committed_delivery);
        self.app
            .pending_projection_inputs
            .remove(&(id.to_owned(), committed_run.clone()));
        if pending.outbound.is_some() {
            // Once a newer run commits an outbound delivery, prune any superseded
            // Acknowledged staging left behind by an earlier run.
            self.app
                .pending_projection_inputs
                .retain(|(agent_id, run), inputs| {
                    !(agent_id == id
                        && run != &committed_run
                        && inputs.path == ProjectionPath::Acknowledged)
                });
        }
        Ok(pending.outbound)
    }

    /// Commits a recovered post-restart delivery payload and all its history cursor/key updates
    /// in a single SQLite transaction so a crash or power cut can never advance cursors without
    /// durably retaining the answer payload for replay.
    pub(super) fn commit_recovered_projection_delivery(
        &mut self,
        leased_agent_id: &str,
        requested_provider_run_id: &str,
        event: RelayPeerEvent,
        completion_key: Option<String>,
        projected_notice_sequences: &[u64],
        cursor_batches: &[crate::history::leased_projection::LeasedProjectionCursorBatch],
    ) -> Result<DrainedLeasedProjection, DaemonError> {
        let mut next_delivery = self.projection_delivery(leased_agent_id)?.clone();
        if let Some(key) = completion_key {
            next_delivery.note_projected_completion(&key);
        }
        for sequence in projected_notice_sequences {
            next_delivery.note_projected_notice(*sequence);
        }
        next_delivery.last_sequence += 1;
        let sequence = next_delivery.last_sequence;
        next_delivery.unacknowledged = Some(RetainedProjection {
            sequence,
            provider_run_id: requested_provider_run_id.to_string(),
            event: event.clone(),
        });
        let sanitized = next_delivery.sanitized_for_durable_storage();
        let delivery_json =
            serde_json::to_string(&sanitized).map_err(|error| DaemonError::LocalTransport {
                operation: "encode recovered leased projection delivery",
                message: error.to_string(),
            })?;
        self.app
            .operational_history_store()
            .commit_leased_projection_recovery(leased_agent_id, &delivery_json, cursor_batches)?;
        self.app
            .leased_projection_deliveries
            .insert(leased_agent_id.to_string(), next_delivery);
        Ok(DrainedLeasedProjection { event, sequence })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DaemonConfig;
    use crate::terminal::TerminalOutputKind;

    fn leased_app_with_output(
        text: &[u8],
    ) -> (
        crate::app::DaemonApp,
        crate::execution_lease::LeasedAgent,
        String,
    ) {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).expect("daemon should bootstrap");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease("home-kernel", "session-1", "agent-home-1", false, "user")
            .expect("execution lease should be created");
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
            .expect("leased agent should be created");
        let (run, _) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased.id, "remote leased prompt\n", Vec::new())
            .expect("leased prompt should submit");
        emit_output(&mut app, &leased, &run, text);
        (app, leased, run)
    }

    fn emit_output(
        app: &mut crate::app::DaemonApp,
        leased: &crate::execution_lease::LeasedAgent,
        run: &str,
        text: &[u8],
    ) {
        app.terminal_mut().fan_out_output(
            &leased.backing_session_id,
            run,
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some(format!("output-{}", String::from_utf8_lossy(text))),
            vec![leased.backing_attachment_id.clone()],
            text,
        );
    }

    fn drain(
        app: &mut crate::app::DaemonApp,
        leased: &crate::execution_lease::LeasedAgent,
        run: &str,
        acknowledged: u64,
    ) -> Option<(Vec<String>, u64)> {
        RemoteLeaseRuntime::new(app)
            .drain_acknowledged_leased_runtime_projection(
                &leased.id,
                run,
                false,
                true,
                acknowledged,
            )
            .expect("drain should succeed")
            .map(|drained| {
                let RelayPeerEvent::LeasedRuntimeProjection { output_chunks, .. } = drained.event;
                let texts = output_chunks
                    .into_iter()
                    .filter(|chunk| chunk.kind == TerminalOutputKind::ProviderOutput)
                    .map(|chunk| String::from_utf8_lossy(&chunk.bytes).into_owned())
                    .collect();
                (texts, drained.sequence)
            })
    }

    #[test]
    fn lease_handover_keeps_the_unacknowledged_answer_and_notices_across_an_upgrade() {
        let (mut app, leased, run) = leased_app_with_output(b"ANSWER");
        assert_eq!(
            drain(&mut app, &leased, &run, 0),
            Some((vec!["ANSWER".to_string()], 1))
        );
        let mut part = serde_json::to_value(app.lease_handovers().remove(0)).unwrap();
        let delivery = &mut part["projection_delivery"];
        // The previous release handed over plain notices without a completion index.
        delivery
            .as_object_mut()
            .unwrap()
            .remove("projected_completion_keys");
        let event = &mut delivery["unacknowledged"]["event"];
        event["completions"] = serde_json::json!([{"message_id":"done","completed_at_ms":42}]);
        let mut malformed = part.clone();
        malformed["projection_delivery"]["unacknowledged"]["event"]["notices"] =
            serde_json::json!(["Working", 7]);
        assert!(serde_json::from_value::<crate::app::LeaseHandover>(malformed).is_err());
        for (notice, kinds, kind) in [
            (serde_json::json!("Working"), None, "status"),
            (serde_json::json!("Working"), Some("error"), "error"),
            (
                serde_json::json!({"message":"Working", "notice_kind":"error"}),
                None,
                "error",
            ),
        ] {
            let mut input = part.clone();
            let event = &mut input["projection_delivery"]["unacknowledged"]["event"];
            event["notices"] = serde_json::json!([notice]);
            if let Some(kind) = kinds {
                event["notice_kinds"] = serde_json::json!([kind]);
            }
            let lease: crate::app::LeaseHandover = serde_json::from_value(input).unwrap();
            assert_eq!(
                lease.backing_agent(),
                (
                    leased.backing_session_id.as_str(),
                    leased.backing_agent_id.as_str()
                )
            );
            let saved = serde_json::to_value(lease).unwrap();
            assert_eq!(saved["projection_delivery"]["last_sequence"], 1);
            let pending = &saved["projection_delivery"]["unacknowledged"];
            assert_eq!(pending["provider_run_id"], run);
            assert_eq!(pending["sequence"], 1);
            let mut expected = part["projection_delivery"]["unacknowledged"]["event"].clone();
            // The texts stay as v0.1.2 reads them, so it can also take this copy over again.
            expected["notices"] = serde_json::json!(["Working"]);
            expected["notice_kinds"] = serde_json::json!([kind]);
            assert_eq!(pending["event"], expected);
        }
    }

    // MP-08 / MP-10 A10-S02: a 170 s relay partition lost the final PART_DONE text
    // because the drain reply that carried it died with the worker's relay writer.
    #[test]
    fn a_drain_reply_lost_on_the_way_home_is_answered_again() {
        let (mut app, leased, run) = leased_app_with_output(b"PART_DONE");
        let first = drain(&mut app, &leased, &run, 0).expect("the output is drained");
        assert_eq!(first, (vec!["PART_DONE".to_string()], 1));

        // The reply was lost, so the home still acknowledges nothing.
        let again = drain(&mut app, &leased, &run, 0)
            .expect("an unacknowledged projection must be answered again");
        assert_eq!(again, first, "the same projection, under the same number");
    }

    #[test]
    fn an_acknowledged_projection_is_not_sent_twice() {
        let (mut app, leased, run) = leased_app_with_output(b"FIRST");
        assert_eq!(
            drain(&mut app, &leased, &run, 0),
            Some((vec!["FIRST".to_string()], 1))
        );
        // Output that arrives while a projection is unacknowledged waits for the next one.
        emit_output(&mut app, &leased, &run, b"SECOND");
        assert_eq!(
            drain(&mut app, &leased, &run, 0),
            Some((vec!["FIRST".to_string()], 1))
        );
        assert_eq!(
            drain(&mut app, &leased, &run, 1),
            Some((vec!["SECOND".to_string()], 2))
        );
        let after = drain(&mut app, &leased, &run, 2).map(|(texts, _)| texts);
        assert!(
            after.unwrap_or_default().is_empty(),
            "nothing is sent twice"
        );
    }

    #[test]
    fn a_restarted_worker_numbers_after_the_homes_acknowledgement() {
        // The home applied five projections before the worker restarted.
        let (mut app, leased, run) = leased_app_with_output(b"AFTER_RESTART");
        assert_eq!(
            drain(&mut app, &leased, &run, 5),
            Some((vec!["AFTER_RESTART".to_string()], 6))
        );
        assert_eq!(
            drain(&mut app, &leased, &run, 5),
            Some((vec!["AFTER_RESTART".to_string()], 6)),
            "a lost reply after the restart is answered again"
        );
    }
}
