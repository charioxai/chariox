// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::managed_activity_persistence::ManagedActivityCounts;
use super::*;

#[cfg(any(test, feature = "test-support"))]
pub struct ManagedActivityRecordPause {
    pub arrived: std::sync::mpsc::SyncSender<()>,
    pub release: std::sync::Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>,
}

#[cfg(any(test, feature = "test-support"))]
pub struct ManagedActivityLockProbe {
    pub attempted: std::sync::mpsc::SyncSender<()>,
    pub acquired: std::sync::mpsc::SyncSender<()>,
}

/// How often an idle managed kernel samples what its agents have registered.
pub fn working_agent_sample_interval() -> std::time::Duration {
    if chariox_kernel_base::is_test_harness() {
        std::time::Duration::from_millis(100)
    } else {
        std::time::Duration::from_secs(5)
    }
}

impl KernelRuntimeState {
    #[cfg(any(test, feature = "test-support"))]
    pub fn managed_activity_record_call_count_for_test(&self) -> u64 {
        self.owned
            .managed_activity_record_calls
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn managed_activity_change_sequence(&self) -> u64 {
        self.owned.runtime_projection_changes.sequence()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn managed_activity_snapshot(&self) -> (u64, u8) {
        let _mutation = self
            .owned
            .managed_activity_mutation_lock
            .lock()
            .expect("managed activity mutation mutex poisoned");
        loop {
            let sequence = self.managed_activity_change_sequence();
            let working_agent_count = self.owned.managed_working_agent_count_unlocked();
            if sequence == self.managed_activity_change_sequence() {
                return (sequence, working_agent_count);
            }
        }
    }

    pub fn ensure_managed_activity_tracking(
        &self,
        kernel_id: &str,
    ) -> Result<(), crate::error::DaemonError> {
        let _mutation = self
            .owned
            .managed_activity_mutation_lock
            .lock()
            .expect("managed activity mutation mutex poisoned");
        let sequence = self.managed_activity_change_sequence();
        self.owned
            .managed_activity_transitions
            .enable_before_activity(kernel_id, sequence)?;
        drop(_mutation);
        self.owned.managed_activity_transitions.prepare()?;
        self.owned.record_managed_activity_transition();
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn managed_activity_report_snapshot(
        &self,
    ) -> Result<(u64, super::ManagedActivityObservation), crate::error::DaemonError> {
        self.managed_activity_report_snapshot_with_transition()
            .map(|(sequence, observation, _)| (sequence, observation))
    }

    pub fn managed_activity_report_snapshot_with_transition(
        &self,
    ) -> Result<(u64, super::ManagedActivityObservation, u64), crate::error::DaemonError> {
        self.owned.room_execs.report_work();
        self.owned.room_terminals.report_work();
        self.owned.managed_activity_transitions.prepare()?;
        loop {
            let (sequence, counts) = {
                let _mutation = self
                    .owned
                    .managed_activity_mutation_lock
                    .lock()
                    .expect("managed activity mutation mutex poisoned");
                let sequence = self.managed_activity_change_sequence();
                let counts = self.owned.managed_activity_counts_unlocked();
                self.owned
                    .managed_activity_transitions
                    .record_registration_change(|| {
                        (sequence, counts, crate::session::unix_epoch_ms())
                    })?;
                (sequence, counts)
            };
            self.owned.managed_activity_transitions.flush()?;
            let _mutation = self
                .owned
                .managed_activity_mutation_lock
                .lock()
                .expect("managed activity mutation mutex poisoned");
            if sequence != self.managed_activity_change_sequence()
                || counts != self.owned.managed_activity_counts_unlocked()
            {
                continue;
            }
            let (transition_sequence, observation) = self
                .owned
                .managed_activity_transitions
                .durable_observation_with_sequence(counts.working_agent_count)?;
            return Ok((sequence, observation, transition_sequence));
        }
    }

    pub async fn wait_for_managed_activity_transition_after(
        &self,
        mut sequence: u64,
        observation: super::ManagedActivityObservation,
    ) -> Result<(u64, super::ManagedActivityObservation, u64), crate::error::DaemonError> {
        loop {
            let latest_sequence = self.managed_activity_change_sequence();
            if latest_sequence != sequence {
                let (latest_sequence, latest_observation, local_transition_sequence) =
                    self.managed_activity_report_snapshot_with_transition()?;
                sequence = latest_sequence;
                if latest_observation != observation {
                    return Ok((sequence, latest_observation, local_transition_sequence));
                }
            }
            tokio::select! {
                _ = self.owned.runtime_projection_changes.wait_for_change_after(sequence) => {}
                // Wakes are registered and settled in the ledger, session triggers
                // and watchers, which share no mutation boundary: sample them.
                _ = tokio::time::sleep(working_agent_sample_interval()) => {
                    let (latest_sequence, latest_observation, local_transition_sequence) =
                        self.managed_activity_report_snapshot_with_transition()?;
                    sequence = latest_sequence;
                    if latest_observation != observation {
                        return Ok((sequence, latest_observation, local_transition_sequence));
                    }
                }
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn managed_working_agent_count(&self) -> u8 {
        let _mutation = self
            .owned
            .managed_activity_mutation_lock
            .lock()
            .expect("managed activity mutation mutex poisoned");
        self.owned.managed_working_agent_count_unlocked()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn durable_state_store_for_managed_activity_test(
        &self,
    ) -> crate::durable_state::DurableKernelStateStore {
        self.owned.durable_state_store.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn restore_room_for_managed_activity_test(&self, room: &str) {
        self.owned
            .session_store
            .restore_session(crate::session::RuntimeSession::new(
                room,
                crate::session::ProjectId::test(),
                None,
                "workspace",
                "worktree",
                "machine",
                "kernel",
            ));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn record_managed_activity_transition_for_test(&self) {
        self.owned.record_managed_activity_transition();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_prompt_activity_for_managed_activity_test(&self, provider_run_id: &str) {
        let _ = self.owned.clear_prompt_activity(provider_run_id);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_next_managed_activity_record_for_test(
        &self,
        arrived: std::sync::mpsc::SyncSender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        *self
            .owned
            .managed_activity_before_record_pause
            .lock()
            .expect("managed activity test pause mutex poisoned") =
            Some(ManagedActivityRecordPause {
                arrived,
                release: std::sync::Arc::new(std::sync::Mutex::new(release)),
            });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn probe_next_managed_activity_lock_for_test(
        &self,
        attempted: std::sync::mpsc::SyncSender<()>,
        acquired: std::sync::mpsc::SyncSender<()>,
    ) {
        *self
            .owned
            .managed_activity_next_lock_probe
            .lock()
            .expect("managed activity test lock probe mutex poisoned") =
            Some(ManagedActivityLockProbe {
                attempted,
                acquired,
            });
    }
}

impl KernelRuntimeState {
    /// Owned commands and Environment operations keep a managed kernel from stopping;
    /// the same stop fence refuses new work.
    pub fn link_work_to_managed_kernel(&mut self) {
        let Some(gate) = self.owned.managed_kernel_quiescence.clone() else {
            return;
        };
        let owned = self.owned.clone();
        let callback = self.managed_work_activity.insert(Arc::new(move || {
            owned.begin_managed_activity_mutation().record();
            owned.runtime_projection_changes.record_change();
        }));
        self.owned
            .room_terminals
            .link_managed_kernel(gate.clone(), Arc::downgrade(callback));
        self.owned
            .room_execs
            .link_managed_kernel(gate.clone(), Arc::downgrade(callback));
        self.owned
            .project_environment_setups
            .link_managed_kernel(gate.clone(), Arc::downgrade(callback));
        self.owned
            .environment_operations
            .link_managed_kernel(gate, Arc::downgrade(callback));
    }
}

impl KernelRuntimeOwnedState {
    pub fn managed_working_agent_count_unlocked(&self) -> u8 {
        self.managed_activity_counts_unlocked().working_agent_count
    }

    /// The current observation of the durable activity, after recording what
    /// agents registered since the last boundary.
    pub fn current_managed_activity_observation_unlocked(
        &self,
    ) -> Result<(u64, super::ManagedActivityObservation), crate::error::DaemonError> {
        self.record_registration_change_unlocked();
        self.managed_activity_transitions
            .durable_observation_with_sequence(self.managed_working_agent_count_unlocked())
    }

    pub fn managed_activity_counts_unlocked(&self) -> ManagedActivityCounts {
        let active_turns = self.active_turns.snapshot();
        let sessions = self
            .session_store
            .list_non_ended_sessions_including_hidden();
        // MP-09 A03: a live owned process is work; a future timer alone is not.
        let active_turn_count = active_turns.len() + self.agent_wakes.processes.count();
        let any_work = work_in_flight(active_turn_count, &sessions)
            .max(u8::from(self.room_terminals.has_running_work()))
            .max(u8::from(self.room_execs.has_running_work()))
            .max(u8::from(
                self.active_file_operations
                    .load(std::sync::atomic::Ordering::Acquire)
                    != 0,
            ))
            .max(u8::from(self.project_environment_setups.has_running_work()))
            .max(u8::from(self.environment_operations.has_running_work()));
        // Capability expiry is sampled like a registered wake, rather than
        // being an in-flight mutation that requires its own completion event.
        let pending_transfer = u8::from(
            self.managed_context_transfers
                .has_pending_transfer(crate::session::unix_epoch_ms())
                || self.has_pending_upload(),
        );

        let mut in_flight: BTreeSet<(&str, &str)> = BTreeSet::new();
        for turn in active_turns.values() {
            in_flight.insert((&turn.session_id, &turn.agent_id));
        }
        for session in &sessions {
            let room = session.id();
            for agent in session.agents_with_prompt_work() {
                in_flight.insert((room, agent));
            }
            for agent in session
                .active_interactions()
                .iter()
                .filter_map(|interaction| interaction.agent_id())
            {
                in_flight.insert((room, agent));
            }
        }
        let mut working = in_flight.clone();
        for session in &sessions {
            for trigger in session.agent_triggers().iter().filter(|t| t.enabled()) {
                working.insert((session.id(), trigger.agent_id()));
            }
        }
        let awaiting = self.durable_state_store.agents_awaiting_wake();
        let live_rooms: BTreeSet<&str> = sessions.iter().map(|session| session.id()).collect();
        match &awaiting {
            Ok(awaiting) => working.extend(
                awaiting
                    .iter()
                    .filter(|(room, _)| live_rooms.contains(room.as_str()))
                    .map(|(room, agent)| (room.as_str(), agent.as_str())),
            ),
            Err(error) => {
                // A ledger that cannot be read must not let the machine stop
                // with wakes armed in it.
                crate::logging::error_with_fields(
                    "managed_kernel.activity",
                    "managed activity could not read registered wakes; counting one working agent",
                    serde_json::json!({ "error": error.to_string() }),
                );
            }
        }
        // Work no agent owns (a terminal command, a workflow run) counts as one
        // agent, so zero always means the machine has nothing to wait for.
        let count = |agents: usize, floor: u8| u8::try_from(agents).unwrap_or(u8::MAX).max(floor);
        ManagedActivityCounts {
            working_agent_count: count(
                working.len(),
                any_work
                    .max(pending_transfer)
                    .max(u8::from(awaiting.is_err())),
            ),
            in_flight_agent_count: count(in_flight.len(), any_work),
        }
    }

    pub fn record_registration_change_unlocked(&self) {
        if let Err(error) = self
            .managed_activity_transitions
            .record_registration_change(|| {
                (
                    self.runtime_projection_changes.sequence(),
                    self.managed_activity_counts_unlocked(),
                    crate::session::unix_epoch_ms(),
                )
            })
        {
            crate::logging::error_with_fields(
                "managed_kernel.activity",
                "managed registration change could not be persisted",
                serde_json::json!({
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub fn record_managed_activity_transition(&self) {
        self.begin_managed_activity_mutation().record();
    }

    pub fn flush_managed_activity(&self) {
        if let Err(error) = self.managed_activity_transitions.flush() {
            crate::logging::error_with_fields(
                "managed_kernel.activity",
                "managed activity transition could not be persisted",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
    }

    pub fn begin_managed_activity_mutation(&self) -> ManagedActivityMutation<'_> {
        #[cfg(any(test, feature = "test-support"))]
        let probe = self
            .managed_activity_next_lock_probe
            .lock()
            .expect("managed activity test lock probe mutex poisoned")
            .take();
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = probe.as_ref() {
            probe
                .attempted
                .send(())
                .expect("managed activity lock attempt receiver should remain available");
        }
        let guard = self
            .managed_activity_mutation_lock
            .lock()
            .expect("managed activity mutation mutex poisoned");
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = probe {
            probe
                .acquired
                .send(())
                .expect("managed activity lock acquisition receiver should remain available");
        }
        ManagedActivityMutation {
            state: self,
            _guard: guard,
        }
    }

    pub fn begin_managed_activity_admission(
        &self,
    ) -> Result<Option<super::ManagedKernelAdmissionGuard<'_>>, crate::error::DaemonError> {
        self.managed_kernel_quiescence
            .as_ref()
            .map(|gate| gate.admission_guard())
            .transpose()
    }

    pub fn record_managed_activity_transition_unlocked(&self) {
        self.record_managed_activity_transition_at_unlocked(None)
    }

    pub fn record_managed_activity_transition_at_unlocked(&self, observed_at_ms: Option<u64>) {
        self.publish_outside_run_states(None);
        #[cfg(any(test, feature = "test-support"))]
        self.managed_activity_record_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if !self.managed_activity_transitions.is_enabled() {
            return;
        }
        #[cfg(any(test, feature = "test-support"))]
        let pause = self
            .managed_activity_before_record_pause
            .lock()
            .expect("managed activity test pause mutex poisoned")
            .take();
        #[cfg(any(test, feature = "test-support"))]
        if let Some(pause) = pause {
            pause
                .arrived
                .send(())
                .expect("managed activity record arrival receiver should remain available");
            pause
                .release
                .lock()
                .expect("managed activity record release mutex poisoned")
                .recv_timeout(std::time::Duration::from_secs(2))
                .expect("managed activity record pause should be released");
        }
        if let Err(error) = self
            .managed_activity_transitions
            .capture_current_transition(|| {
                (
                    self.runtime_projection_changes.sequence(),
                    self.managed_activity_counts_unlocked(),
                    observed_at_ms.unwrap_or_else(crate::session::unix_epoch_ms),
                )
            })
        {
            crate::logging::error_with_fields(
                "managed_kernel.activity",
                "managed activity transition could not be persisted",
                serde_json::json!({
                    "error": error.to_string(),
                }),
            );
        }
    }
}

pub struct ManagedActivityMutation<'a> {
    pub state: &'a KernelRuntimeOwnedState,
    pub _guard: std::sync::MutexGuard<'a, ()>,
}

impl ManagedActivityMutation<'_> {
    // Sequence the sample with its mutation, then let the ordered journal drain
    // without keeping the mutation mutex across disk or SQLite persistence.
    pub fn record(self) {
        self.state.record_managed_activity_transition_unlocked();
        drop(self._guard);
        self.state.flush_managed_activity();
    }

    pub fn record_prompt_finish_at(self, observed_at_ms: Option<u64>) {
        // A delayed completion may predate another turn that finished while
        // this one kept the aggregate busy. Include all cleared turns, even
        // provider-less turns removed by agent/session cleanup.
        let aggregate_finished_at_ms = self
            .state
            .managed_activity_transitions
            .record_prompt_finish(observed_at_ms.unwrap_or_else(crate::session::unix_epoch_ms));
        self.state
            .record_managed_activity_transition_at_unlocked(Some(aggregate_finished_at_ms));
        drop(self._guard);
        self.state.flush_managed_activity();
    }
}

pub fn work_in_flight(active_turn_count: usize, sessions: &[crate::session::RuntimeSession]) -> u8 {
    if active_turn_count > 0
        || sessions.iter().any(|session| {
            session.has_any_prompt_work()
                || !session.active_interactions().is_empty()
                || session.has_active_session_task()
                || session.has_pending_session_task()
        })
    {
        1
    } else {
        0
    }
}
