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
    /// Home steer prompt IDs already projected as claimed for this leased agent.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    projected_claimed_steer_ids: BTreeSet<String>,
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

    pub fn note_projected_claimed_steer(&mut self, prompt_id: &str) {
        self.projected_claimed_steer_ids
            .insert(prompt_id.to_string());
    }

    pub fn is_claimed_steer_projected(&self, prompt_id: &str) -> bool {
        self.projected_claimed_steer_ids.contains(prompt_id)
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
            .is_some_and(|retained| retained.provider_run_id == provider_run_id)
    }

    fn sanitized_for_durable_storage(&self) -> Self {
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

#[derive(Debug)]
pub struct DrainedLeasedProjection {
    pub event: RelayPeerEvent,
    /// The home acknowledges this number before the next projection is drained.
    pub sequence: u64,
}

impl RemoteLeaseRuntime<'_> {
    pub fn projection_delivery(&mut self, leased_agent_id: &str) -> &mut LeasedProjectionDelivery {
        if !self
            .app
            .leased_projection_deliveries
            .contains_key(leased_agent_id)
        {
            let loaded = self
                .app
                .operational_history_store()
                .load_leased_projection_delivery(leased_agent_id)
                .ok()
                .flatten()
                .and_then(|json| serde_json::from_str::<LeasedProjectionDelivery>(&json).ok())
                .unwrap_or_default();
            self.app
                .leased_projection_deliveries
                .insert(leased_agent_id.to_string(), loaded);
        }
        self.app
            .leased_projection_deliveries
            .entry(leased_agent_id.to_string())
            .or_default()
    }

    pub(super) fn persist_projection_delivery(&self, leased_agent_id: &str) {
        if let Err(error) = self.save_projection_delivery(leased_agent_id) {
            crate::logging::warn_with_fields(
                "daemon.remote_lease",
                "could not persist leased projection delivery state",
                serde_json::json!({
                    "leased_agent_id": leased_agent_id,
                    "error": error.to_string(),
                }),
            );
        }
    }

    fn save_projection_delivery(&self, leased_agent_id: &str) -> Result<(), DaemonError> {
        let Some(delivery) = self.app.leased_projection_deliveries.get(leased_agent_id) else {
            return Ok(());
        };
        let sanitized = delivery.sanitized_for_durable_storage();
        let json =
            serde_json::to_string(&sanitized).map_err(|error| DaemonError::LocalTransport {
                operation: "encode leased projection delivery",
                message: error.to_string(),
            })?;
        self.app
            .operational_history_store()
            .save_leased_projection_delivery(leased_agent_id, &json)
    }

    /// Reuse the ordinary delivery acknowledgement without consuming another batch.
    pub fn acknowledge_leased_runtime_projection(
        &mut self,
        leased_agent_id: &str,
        acknowledged: u64,
    ) {
        let delivery = self.projection_delivery(leased_agent_id);
        let prev_seq = delivery.last_sequence;
        let cleared = delivery
            .unacknowledged
            .as_ref()
            .is_some_and(|retained| retained.sequence <= acknowledged);
        delivery.last_sequence = delivery.last_sequence.max(acknowledged);
        if cleared {
            delivery.unacknowledged = None;
        }
        if cleared || (delivery.last_sequence != prev_seq && delivery.unacknowledged.is_some()) {
            self.persist_projection_delivery(leased_agent_id);
        }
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
        self.acknowledge_leased_runtime_projection(leased_agent_id, acknowledged);
        let retained = self
            .app
            .leased_projection_deliveries
            .get(leased_agent_id)
            .and_then(|delivery| delivery.unacknowledged.clone());
        // A projection of another run is from a turn the home has already settled
        // without it; the home only applies projections for the run it asks about
        // (or a verified successor run of a finished turn after worker restart).
        if let Some(retained) = retained {
            let matches_run = retained.provider_run_id == provider_run_id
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
        let previous_delivery = self.projection_delivery(leased_agent_id).clone();
        let Some((_target_daemon_id, event)) = self.drain_leased_runtime_projection_with_recovery(
            leased_agent_id,
            provider_run_id,
            pump_output,
            replay_settled_completion,
        )?
        else {
            return Ok(None);
        };
        let delivery = self.projection_delivery(leased_agent_id);
        delivery.last_sequence += 1;
        let sequence = delivery.last_sequence;
        delivery.unacknowledged = Some(RetainedProjection {
            sequence,
            provider_run_id: provider_run_id.to_string(),
            event: event.clone(),
        });
        if let Err(error) = self.save_projection_delivery(leased_agent_id) {
            self.app
                .leased_projection_deliveries
                .insert(leased_agent_id.to_string(), previous_delivery);
            return Err(error);
        }
        Ok(Some(DrainedLeasedProjection { event, sequence }))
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
        let mut next_delivery = self.projection_delivery(leased_agent_id).clone();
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
