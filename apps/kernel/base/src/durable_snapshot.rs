#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::time::sleep;

use crate::agent::{AgentInstance, AgentServiceStore};
use crate::durable_state::{
    DurableCheckpointEntity, DurableCheckpointMarker, DurableEventTailStatistics,
    DurableKernelStateStore,
};
use crate::error::DaemonError;
use crate::runtime::metaagent_event::{
    MetaagentEventRecord, MetaagentEventStore, MetaagentEventSubscription,
};
use crate::session::{
    DurablePromptPrivateState, RuntimeProject, RuntimeSession, SessionStateStore,
};
use crate::slice::{
    SliceBackupRecord, SliceBackupRestoreAcknowledgementRecord,
    SliceBackupRestoreTransactionRecord, SliceRecord, SliceSavedStateRecord, SliceStore,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DurableKernelSnapshotPayload {
    #[serde(default)]
    pub projects: Vec<RuntimeProject>,
    pub sessions: Vec<RuntimeSession>,
    #[serde(default)]
    pub prompt_private_states: Vec<DurablePromptPrivateState>,
    pub agents: Vec<AgentInstance>,
    #[serde(default)]
    pub slices: Vec<SliceRecord>,
    #[serde(default)]
    pub slice_saved_states: Vec<SliceSavedStateRecord>,
    #[serde(default)]
    pub slice_backups: Vec<SliceBackupRecord>,
    #[serde(default)]
    pub pending_slice_backup_restores: Vec<SliceBackupRestoreTransactionRecord>,
    #[serde(default)]
    pub pending_slice_backup_restore_acknowledgements: Vec<SliceBackupRestoreAcknowledgementRecord>,
    #[serde(default)]
    pub metaagent_event_records: Vec<MetaagentEventRecord>,
    #[serde(default)]
    pub metaagent_event_subscriptions: Vec<MetaagentEventSubscription>,
    /// The checkpoint replaces the prompt-state records that carried these settlements.
    #[serde(default)]
    pub ended_turns: Vec<crate::durable_prompt_state::HeldEndedTurn>,
}

impl DurableKernelSnapshotPayload {
    pub fn capture(
        sessions: &SessionStateStore,
        agents: &AgentServiceStore,
        slices: &SliceStore,
        metaagent_events: &MetaagentEventStore,
        prompts: &crate::runtime::prompt_state::PromptStateOwner,
    ) -> Self {
        // The Room's prompt state and the held turns are read together, between turn removals,
        // so a checkpoint never stores a removal whose append has not committed.
        let turn_removals = prompts.lock_turn_removals();
        let projects = sessions.read().durable_projects();
        let durable_sessions = sessions.read().durable_sessions();
        let held_ended_turns = prompts.held_ended_turns();
        drop(turn_removals);
        let durable_session_ids = durable_sessions
            .iter()
            .map(|session| session.id().to_string())
            .collect::<std::collections::BTreeSet<_>>();
        let prompt_private_states = durable_sessions
            .iter()
            .flat_map(RuntimeSession::durable_prompt_private_states)
            .collect();
        let agents: Vec<_> = agents
            .list_agents()
            .into_iter()
            .filter(|agent| durable_session_ids.contains(agent.session_id()))
            .collect();
        let slice_records = slices.list();
        let slice_saved_states = slices.list_saved_states();
        let slice_backups = slices.list_backups();
        let pending_slice_backup_restores = slices.list_pending_backup_restores();
        let pending_slice_backup_restore_acknowledgements =
            slices.list_pending_restore_acknowledgements();
        let metaagent_snapshot = metaagent_events.snapshot();
        let ended_turns = held_ended_turns
            .into_iter()
            .filter(|(session_id, _, _)| durable_session_ids.contains(session_id))
            .map(
                |(session_id, agent_id, ended_turn)| crate::durable_prompt_state::HeldEndedTurn {
                    session_id,
                    agent_id,
                    ended_turn,
                },
            )
            .collect();
        Self {
            projects,
            sessions: durable_sessions,
            prompt_private_states,
            agents,
            slices: slice_records,
            slice_saved_states,
            slice_backups,
            pending_slice_backup_restores,
            pending_slice_backup_restore_acknowledgements,
            metaagent_event_records: metaagent_snapshot.records,
            metaagent_event_subscriptions: metaagent_snapshot.subscriptions,
            ended_turns,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableSnapshotTickOutcome {
    pub latest_event_sequence: u64,
    pub previous_checkpoint_sequence: u64,
    pub tail_event_count: u64,
    pub tail_bytes: u64,
    pub wrote_snapshot: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurableCheckpointPolicy {
    pub changed_entity_limit: u64,
    pub tail_byte_limit: u64,
    pub elapsed_time_limit: Duration,
    pub hard_tail_byte_limit: u64,
}

impl DurableCheckpointPolicy {
    pub fn new(
        changed_entity_limit: u64,
        tail_byte_limit: u64,
        elapsed_time_limit: Duration,
        hard_tail_byte_limit: u64,
    ) -> Self {
        Self {
            changed_entity_limit: changed_entity_limit.max(1),
            tail_byte_limit: tail_byte_limit.max(1),
            elapsed_time_limit: elapsed_time_limit.max(Duration::from_secs(1)),
            hard_tail_byte_limit: hard_tail_byte_limit.max(tail_byte_limit.max(1)),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn event_count_only(changed_entity_limit: u64) -> Self {
        Self::new(
            changed_entity_limit,
            u64::MAX,
            Duration::from_secs(u32::MAX as u64),
            u64::MAX,
        )
    }

    pub fn from_user_state_config(state: &crate::config::UserStateConfig) -> Option<Self> {
        if state.snapshot_interval_events.is_none()
            && state.snapshot_interval_bytes.is_none()
            && state.snapshot_interval_seconds.is_none()
            && state.snapshot_max_tail_bytes.is_none()
        {
            return None;
        }
        let tail_byte_limit = state
            .snapshot_interval_bytes
            .map(u64::from)
            .unwrap_or(u64::MAX);
        Some(Self::new(
            state
                .snapshot_interval_events
                .map(u64::from)
                .unwrap_or(u64::MAX),
            tail_byte_limit,
            Duration::from_secs(
                state
                    .snapshot_interval_seconds
                    .map(u64::from)
                    .unwrap_or(u32::MAX as u64),
            ),
            state
                .snapshot_max_tail_bytes
                .map(u64::from)
                .unwrap_or(u64::MAX),
        ))
    }
}

pub struct DurableSnapshotSources {
    pub durable_state: DurableKernelStateStore,
    pub sessions: SessionStateStore,
    pub agents: AgentServiceStore,
    pub slices: SliceStore,
    pub metaagent_events: MetaagentEventStore,
    pub prompts: crate::runtime::prompt_state::PromptStateOwner,
}

#[derive(Clone)]
pub struct DurableSnapshotScheduler {
    owner_id: String,
    durable_state: DurableKernelStateStore,
    sessions: SessionStateStore,
    agents: AgentServiceStore,
    slices: SliceStore,
    metaagent_events: MetaagentEventStore,
    prompts: crate::runtime::prompt_state::PromptStateOwner,
    policy: DurableCheckpointPolicy,
    checkpoint_marker: Arc<Mutex<Option<DurableCheckpointMarker>>>,
    #[cfg(any(test, feature = "test-support"))]
    tail_queries: Arc<AtomicU64>,
}

impl DurableSnapshotScheduler {
    #[cfg(any(test, feature = "test-support"))]
    #[allow(
        clippy::too_many_arguments,
        reason = "Keep explicit durable stores at the snapshot wiring boundary."
    )]
    pub fn new(
        owner_id: impl Into<String>,
        sources: DurableSnapshotSources,
        interval_events: u64,
    ) -> Self {
        Self::new_with_policy(
            owner_id,
            sources,
            DurableCheckpointPolicy::event_count_only(interval_events),
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Keep explicit durable stores at the snapshot wiring boundary."
    )]
    pub fn new_with_policy(
        owner_id: impl Into<String>,
        sources: DurableSnapshotSources,
        policy: DurableCheckpointPolicy,
    ) -> Self {
        Self {
            owner_id: owner_id.into(),
            durable_state: sources.durable_state,
            sessions: sources.sessions,
            agents: sources.agents,
            slices: sources.slices,
            metaagent_events: sources.metaagent_events,
            prompts: sources.prompts,
            policy,
            checkpoint_marker: Arc::new(Mutex::new(None)),
            #[cfg(any(test, feature = "test-support"))]
            tail_queries: Arc::new(AtomicU64::new(0)),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn tail_query_count(&self) -> u64 {
        self.tail_queries.load(Ordering::Acquire)
    }

    fn resolve_checkpoint_marker(&self) -> Result<DurableCheckpointMarker, DaemonError> {
        let cached = *self
            .checkpoint_marker
            .lock()
            .expect("durable checkpoint marker lock poisoned");
        if let Some(marker) = cached {
            return Ok(marker);
        }
        let marker = self
            .durable_state
            .latest_checkpoint_marker_for_owner(&self.owner_id)?;
        let mut cached = self
            .checkpoint_marker
            .lock()
            .expect("durable checkpoint marker lock poisoned");
        if cached.is_none() {
            *cached = Some(marker);
        }
        Ok(cached.unwrap_or(marker))
    }

    pub fn tick_once(&self) -> Result<DurableSnapshotTickOutcome, DaemonError> {
        let checkpoint_marker = self.resolve_checkpoint_marker()?;
        if self.durable_state.committed_event_sequence() <= checkpoint_marker.sequence {
            return Ok(DurableSnapshotTickOutcome {
                latest_event_sequence: checkpoint_marker.sequence,
                previous_checkpoint_sequence: checkpoint_marker.sequence,
                tail_event_count: 0,
                tail_bytes: 0,
                wrote_snapshot: false,
            });
        }
        #[cfg(any(test, feature = "test-support"))]
        self.tail_queries.fetch_add(1, Ordering::AcqRel);
        let tail = self
            .durable_state
            .event_tail_statistics(checkpoint_marker.sequence)?;
        let now_ms = crate::session::unix_epoch_ms();
        let should_checkpoint = checkpoint_due(self.policy, checkpoint_marker, tail, now_ms);
        if !should_checkpoint {
            return Ok(DurableSnapshotTickOutcome {
                latest_event_sequence: tail.latest_sequence,
                previous_checkpoint_sequence: checkpoint_marker.sequence,
                tail_event_count: tail.event_count,
                tail_bytes: tail.encoded_bytes,
                wrote_snapshot: false,
            });
        }

        let mut checkpoint_sequence = self
            .sessions
            .wait_for_room_publications_through(tail.latest_sequence);
        if checkpoint_sequence <= checkpoint_marker.sequence {
            return Ok(DurableSnapshotTickOutcome {
                latest_event_sequence: tail.latest_sequence,
                previous_checkpoint_sequence: checkpoint_marker.sequence,
                tail_event_count: tail.event_count,
                tail_bytes: tail.encoded_bytes,
                wrote_snapshot: false,
            });
        }
        self.write_checkpoint(checkpoint_sequence)?;
        let post_checkpoint_tail = self
            .durable_state
            .event_tail_statistics(checkpoint_sequence)?;
        if post_checkpoint_tail.encoded_bytes > self.policy.hard_tail_byte_limit {
            let next_checkpoint_sequence = self
                .sessions
                .wait_for_room_publications_through(post_checkpoint_tail.latest_sequence);
            if next_checkpoint_sequence > checkpoint_sequence {
                checkpoint_sequence = next_checkpoint_sequence;
                self.write_checkpoint(checkpoint_sequence)?;
            }
            let remaining = self
                .durable_state
                .event_tail_statistics(checkpoint_sequence)?;
            if remaining.encoded_bytes > self.policy.hard_tail_byte_limit {
                return Err(DaemonError::LocalTransport {
                    operation: "durable_state.enforce_checkpoint_tail_budget",
                    message: format!(
                        "post-checkpoint event tail is {} bytes, above hard limit {}",
                        remaining.encoded_bytes, self.policy.hard_tail_byte_limit
                    ),
                });
            }
        }
        *self
            .checkpoint_marker
            .lock()
            .expect("durable checkpoint marker lock poisoned") = Some(DurableCheckpointMarker {
            sequence: checkpoint_sequence,
            timestamp_ms: now_ms,
        });

        Ok(DurableSnapshotTickOutcome {
            latest_event_sequence: checkpoint_sequence,
            previous_checkpoint_sequence: checkpoint_marker.sequence,
            tail_event_count: tail.event_count,
            tail_bytes: tail.encoded_bytes,
            wrote_snapshot: true,
        })
    }

    fn write_checkpoint(&self, sequence: u64) -> Result<(), DaemonError> {
        // Workflow transitions persist before publishing their new in-memory
        // projection. Capturing between those two steps would checkpoint the
        // old projection at the new event sequence and skip the event on
        // restart. The shared transition lock makes capture linearizable with
        // the durable commit and in-memory publication.
        let payload = self
            .durable_state
            .with_workflow_runtime_transition_lock(|| {
                Ok(DurableKernelSnapshotPayload::capture(
                    &self.sessions,
                    &self.agents,
                    &self.slices,
                    &self.metaagent_events,
                    &self.prompts,
                ))
            })?;
        self.durable_state.save_entity_checkpoint(
            &self.owner_id,
            sequence,
            checkpoint_entities(&payload)?,
        )?;
        Ok(())
    }

    pub async fn run(self, poll_interval: Duration) {
        let mut marker = self.resolve_checkpoint_marker().ok();
        loop {
            if let Some(current) = marker {
                if self.durable_state.committed_event_sequence() <= current.sequence {
                    self.durable_state
                        .wait_for_event_written_after(current.sequence)
                        .await;
                }
            }
            sleep(poll_interval).await;
            match self.tick_once() {
                Ok(outcome) => {
                    marker = *self
                        .checkpoint_marker
                        .lock()
                        .expect("durable checkpoint marker lock poisoned");
                    if outcome.wrote_snapshot {
                        let writer = self.durable_state.writer_health_snapshot();
                        crate::logging::debug_with_fields(
                            "durable_state.snapshot",
                            "saved durable state snapshot",
                            serde_json::json!({
                                "sequence": outcome.latest_event_sequence,
                                "previous_checkpoint_sequence": outcome.previous_checkpoint_sequence,
                                "tail_event_count": outcome.tail_event_count,
                                "tail_bytes": outcome.tail_bytes,
                                "writer_committed_batches": writer.committed_batches,
                                "writer_committed_records": writer.committed_records,
                                "writer_max_batch_records": writer.max_batch_records,
                            }),
                        );
                    } else if let Some(current) = marker {
                        let observed = outcome
                            .latest_event_sequence
                            .max(self.durable_state.committed_event_sequence());
                        if observed > current.sequence {
                            if self.policy.elapsed_time_limit
                                >= Duration::from_secs(u32::MAX as u64)
                            {
                                self.durable_state
                                    .wait_for_event_written_after(observed)
                                    .await;
                            } else {
                                let elapsed = crate::session::unix_epoch_ms()
                                    .saturating_sub(current.timestamp_ms);
                                let elapsed_limit_ms =
                                    u64::try_from(self.policy.elapsed_time_limit.as_millis())
                                        .unwrap_or(u64::MAX);
                                let remaining = elapsed_limit_ms.saturating_sub(elapsed);
                                let poll_ms =
                                    u64::try_from(poll_interval.as_millis()).unwrap_or(u64::MAX);
                                let wait_ms = remaining.saturating_sub(poll_ms);
                                if wait_ms > 0 {
                                    tokio::select! {
                                        _ = self.durable_state.wait_for_event_written_after(observed) => {}
                                        _ = sleep(Duration::from_millis(wait_ms.min(30_000))) => {}
                                    }
                                }
                            }
                        }
                    }
                }
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "durable_state.snapshot",
                        "failed to save durable state snapshot",
                        serde_json::json!({
                            "error": error.to_string(),
                        }),
                    );
                }
            }
        }
    }
}

fn checkpoint_due(
    policy: DurableCheckpointPolicy,
    marker: DurableCheckpointMarker,
    tail: DurableEventTailStatistics,
    now_ms: u64,
) -> bool {
    let elapsed_baseline_ms = if marker.timestamp_ms > 0 {
        marker.timestamp_ms
    } else {
        tail.oldest_timestamp_ms.unwrap_or(now_ms)
    };
    let elapsed_ms = now_ms.saturating_sub(elapsed_baseline_ms);
    tail.event_count > 0
        && (tail.event_count >= policy.changed_entity_limit
            || tail.encoded_bytes >= policy.tail_byte_limit
            || elapsed_ms >= policy.elapsed_time_limit.as_millis() as u64)
}

fn checkpoint_entities(
    payload: &DurableKernelSnapshotPayload,
) -> Result<Vec<DurableCheckpointEntity>, DaemonError> {
    let payload = serde_json::to_value(payload).map_err(|error| DaemonError::LocalTransport {
        operation: "durable_state.encode_checkpoint_payload",
        message: error.to_string(),
    })?;
    let object = payload
        .as_object()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "durable_state.encode_checkpoint_payload",
            message: "durable checkpoint payload must be an object".to_string(),
        })?;
    let mut entities = Vec::new();
    for (kind, values) in object {
        let values = values
            .as_array()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "durable_state.encode_checkpoint_payload",
                message: format!("durable checkpoint group `{kind}` must be an array"),
            })?;
        for (index, value) in values.iter().enumerate() {
            let id = checkpoint_entity_id(kind, value, index);
            entities.push(DurableCheckpointEntity {
                kind: kind.clone(),
                id,
                payload_json: serde_json::to_string(value).map_err(|error| {
                    DaemonError::LocalTransport {
                        operation: "durable_state.encode_checkpoint_entity",
                        message: error.to_string(),
                    }
                })?,
            });
        }
    }
    Ok(entities)
}

fn checkpoint_entity_id(kind: &str, value: &serde_json::Value, index: usize) -> String {
    if kind == "ended_turns" {
        if let (Some(session_id), Some(agent_id)) = (
            value.get("session_id").and_then(serde_json::Value::as_str),
            value.get("agent_id").and_then(serde_json::Value::as_str),
        ) {
            return format!("{session_id}:{agent_id}");
        }
    }
    if kind == "prompt_private_states" {
        if let (Some(session_id), Some(prompt_id)) = (
            value.get("session_id").and_then(serde_json::Value::as_str),
            value.get("prompt_id").and_then(serde_json::Value::as_str),
        ) {
            return format!("{session_id}:{prompt_id}");
        }
    }
    ["id", "event_id", "subscription_id", "slice_id", "backup_id"]
        .into_iter()
        .find_map(|field| value.get(field).and_then(serde_json::Value::as_str))
        .map(str::to_string)
        .unwrap_or_else(|| format!("{index:020}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::DaemonApp;
    use crate::config::DaemonConfig;
    use crate::session::CreateSessionRequest;

    #[test]
    fn checkpoint_policy_triggers_on_count_bytes_or_elapsed_time() {
        let policy = DurableCheckpointPolicy::new(10, 1_000, Duration::from_secs(30), 2_000);
        let marker = DurableCheckpointMarker {
            sequence: 7,
            timestamp_ms: 10_000,
        };
        let tail = |event_count, encoded_bytes| DurableEventTailStatistics {
            event_count,
            encoded_bytes,
            oldest_timestamp_ms: Some(10_000),
            latest_sequence: 7 + event_count,
        };

        assert!(checkpoint_due(policy, marker, tail(10, 100), 10_001));
        assert!(checkpoint_due(policy, marker, tail(1, 1_000), 10_001));
        assert!(checkpoint_due(policy, marker, tail(1, 100), 40_000));
        assert!(!checkpoint_due(policy, marker, tail(1, 100), 39_999));
        assert!(!checkpoint_due(policy, marker, tail(0, 2_000), 50_000));
    }

    #[test]
    fn prompt_private_checkpoint_ids_are_scoped_by_session() {
        let first = serde_json::json!({
            "session_id": "session-1",
            "prompt_id": "prompt-1"
        });
        let second = serde_json::json!({
            "session_id": "session-2",
            "prompt_id": "prompt-1"
        });

        assert_eq!(
            checkpoint_entity_id("prompt_private_states", &first, 0),
            "session-1:prompt-1"
        );
        assert_eq!(
            checkpoint_entity_id("prompt_private_states", &second, 1),
            "session-2:prompt-1"
        );
    }

    #[test]
    fn snapshot_excludes_ephemeral_runtime_sessions() {
        let mut app =
            DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should bootstrap");
        let (durable_session, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
            .expect("durable session should be created");
        let ephemeral_session = app
            .session_state_store()
            .create_ephemeral_session(
                CreateSessionRequest::new("worker-runtime", "worker-runtime").with_hidden(true),
            )
            .expect("ephemeral runtime session should be created");

        let snapshot = DurableKernelSnapshotPayload::capture(
            &app.session_state_store(),
            app.agents(),
            &app.slices(),
            &app.metaagent_event_store(),
            &app.prompt_state_owner(),
        );

        assert!(snapshot
            .sessions
            .iter()
            .any(|session| session.id() == durable_session.id()));
        assert!(snapshot
            .sessions
            .iter()
            .all(|session| session.id() != ephemeral_session.id()));
    }

    #[test]
    fn snapshot_retains_pending_slice_backup_restore_intent() {
        let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should bootstrap");
        let slice = app
            .slices()
            .create(
                &app.config().daemon_id,
                &app.config().host_machine_id,
                crate::slice::CreateSliceInput {
                    source_slice_ref: None,
                    name: "snapshot-restore".to_string(),
                    backend: crate::slice::SliceBackendKind::LocalDocker,
                    os: "linux".to_string(),
                    display_mode: crate::slice::SliceDisplayMode::Headed,
                    display_backend: Default::default(),
                    workspace_id: None,
                    worktree_id: None,
                    workspace_mount: None,
                    development: None,
                    worker_kernel_ref: None,
                    display_url: None,
                    provider_auth: Vec::new(),
                    from_saved_state: None,
                    now_ms: 1,
                },
            )
            .expect("slice should create");
        let backup = |id: &str| crate::slice::SliceBackupRecord {
            id: id.to_string(),
            name: id.to_string(),
            source_slice_id: slice.id.clone(),
            source_state_id: "snapshot-restore".to_string(),
            image_ref: format!("chariox-slice-backup:{id}"),
            home_archive_path: format!("/tmp/{id}.tar.zst"),
            manifest_path: format!("/tmp/{id}.json"),
            created_at_ms: 2,
            size_bytes: Some(10),
            home_archive_sha256: Some("a".repeat(64)),
            image_id: Some(format!("sha256:{}", "b".repeat(64))),
        };
        let transaction = crate::slice::SliceBackupRestoreTransactionRecord {
            id: "snapshot-restore-transaction".to_string(),
            source_slice_id: slice.id.clone(),
            target_backup: backup("target"),
            rollback_backup: backup("rollback"),
            previous_saved_state: None,
            started_at_ms: 3,
        };
        app.slices()
            .begin_backup_restore_transactionally(transaction.clone(), |_| Ok(()))
            .expect("pending restore should enter the projection");

        let snapshot = DurableKernelSnapshotPayload::capture(
            &app.session_state_store(),
            app.agents(),
            &app.slices(),
            &app.metaagent_event_store(),
            &app.prompt_state_owner(),
        );

        assert_eq!(snapshot.pending_slice_backup_restores, vec![transaction]);
    }

    #[test]
    fn tick_once_skips_until_interval_is_reached() {
        let mut app =
            DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should bootstrap");
        crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
            .expect("session should be created");

        let scheduler = DurableSnapshotScheduler::new(
            app.config().daemon_id.clone(),
            DurableSnapshotSources {
                durable_state: app.durable_state_store(),
                sessions: app.session_state_store(),
                agents: app.agents().clone(),
                slices: app.slices(),
                metaagent_events: app.metaagent_event_store(),
                prompts: app.prompt_state_owner(),
            },
            10,
        );
        let outcome = scheduler.tick_once().expect("tick should succeed");

        assert!(!outcome.wrote_snapshot);
        assert_eq!(
            app.durable_state_store()
                .latest_snapshot_sequence()
                .expect("snapshot sequence should load"),
            0
        );
    }

    #[test]
    fn tick_once_writes_snapshot_when_interval_is_reached() {
        let mut app =
            DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should bootstrap");
        let (session, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
            .expect("session should be created");
        let slice = app
            .slices()
            .create(
                &app.config().daemon_id,
                &app.config().host_machine_id,
                crate::slice::CreateSliceInput {
                    source_slice_ref: None,
                    name: "linux-dev".to_string(),
                    backend: crate::slice::SliceBackendKind::LocalDocker,
                    os: "linux".to_string(),
                    display_mode: crate::slice::SliceDisplayMode::Headed,
                    display_backend: Default::default(),
                    workspace_id: None,
                    worktree_id: None,
                    workspace_mount: Some("/repo".to_string()),
                    development: None,
                    worker_kernel_ref: None,
                    display_url: Some("http://127.0.0.1:6080".to_string()),
                    provider_auth: Vec::new(),
                    from_saved_state: None,
                    now_ms: 42,
                },
            )
            .expect("slice should create");

        let scheduler = DurableSnapshotScheduler::new(
            app.config().daemon_id.clone(),
            DurableSnapshotSources {
                durable_state: app.durable_state_store(),
                sessions: app.session_state_store(),
                agents: app.agents().clone(),
                slices: app.slices(),
                metaagent_events: app.metaagent_event_store(),
                prompts: app.prompt_state_owner(),
            },
            1,
        );
        let outcome = scheduler.tick_once().expect("tick should succeed");
        let snapshot = app
            .durable_state_store()
            .latest_snapshot()
            .expect("snapshot should load")
            .expect("snapshot should exist");

        assert!(outcome.wrote_snapshot);
        assert_eq!(snapshot.sequence, outcome.latest_event_sequence);
        assert_eq!(snapshot.payload["sessions"][0]["id"], session.id());
        assert_eq!(snapshot.payload["slices"][0]["id"], slice.id);
    }

    #[test]
    fn checkpoint_capture_waits_for_workflow_transition_publication() {
        let mut app =
            DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should bootstrap");
        crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
            .expect("session should be created");
        let durable_state = app.durable_state_store();
        let scheduler = DurableSnapshotScheduler::new(
            app.config().daemon_id.clone(),
            DurableSnapshotSources {
                durable_state: durable_state.clone(),
                sessions: app.session_state_store(),
                agents: app.agents().clone(),
                slices: app.slices(),
                metaagent_events: app.metaagent_event_store(),
                prompts: app.prompt_state_owner(),
            },
            1,
        );
        let (attempted_tx, attempted_rx) = std::sync::mpsc::channel();
        let (finished_tx, finished_rx) = std::sync::mpsc::channel();

        let checkpoint = durable_state
            .with_workflow_runtime_transition_lock(|| {
                let checkpoint = std::thread::spawn(move || {
                    attempted_tx.send(()).expect("attempt should signal");
                    let result = scheduler.tick_once();
                    finished_tx.send(()).expect("completion should signal");
                    result
                });
                attempted_rx.recv().expect("checkpoint should attempt");
                assert!(
                    finished_rx.recv_timeout(Duration::from_millis(50)).is_err(),
                    "checkpoint captured while a workflow transition was unpublished",
                );
                Ok(checkpoint)
            })
            .expect("transition lock should release");

        assert!(checkpoint
            .join()
            .expect("checkpoint thread should join")
            .is_ok());
        finished_rx
            .recv()
            .expect("checkpoint should finish after release");
    }

    #[tokio::test]
    async fn tick_once_does_not_need_main_app_lock() {
        let mut app =
            DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should bootstrap");
        crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
            .expect("session should be created");
        let scheduler = DurableSnapshotScheduler::new(
            app.config().daemon_id.clone(),
            DurableSnapshotSources {
                durable_state: app.durable_state_store(),
                sessions: app.session_state_store(),
                agents: app.agents().clone(),
                slices: app.slices(),
                metaagent_events: app.metaagent_event_store(),
                prompts: app.prompt_state_owner(),
            },
            1,
        );
        let app = std::sync::Arc::new(tokio::sync::Mutex::new(app));
        let _guard = app.lock().await;

        let outcome = tokio::time::timeout(Duration::from_secs(1), async {
            scheduler.tick_once().expect("tick should succeed")
        })
        .await
        .expect("snapshot tick should not wait for the app lock");

        assert!(outcome.wrote_snapshot);
    }

    #[tokio::test]
    async fn idle_scheduler_skips_snapshot_polls_until_new_durable_event_commits() {
        let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should bootstrap");
        let durable_state = app.durable_state_store();
        let scheduler = DurableSnapshotScheduler::new(
            app.config().daemon_id.clone(),
            DurableSnapshotSources {
                durable_state: durable_state.clone(),
                sessions: app.session_state_store(),
                agents: app.agents().clone(),
                slices: app.slices(),
                metaagent_events: app.metaagent_event_store(),
                prompts: app.prompt_state_owner(),
            },
            1,
        );
        // Drain any bootstrap events so the scheduler starts caught up.
        let _ = scheduler.tick_once().expect("initial tick should succeed");
        let queries_after_drain = scheduler.tail_query_count();

        let task = tokio::spawn(scheduler.clone().run(Duration::from_millis(20)));
        tokio::time::sleep(Duration::from_millis(140)).await;
        assert_eq!(
            scheduler.tail_query_count(),
            queries_after_drain,
            "idle snapshot scheduler must perform zero SQLite tail polls when no durable events commit"
        );

        let appended = durable_state
            .append_event(
                "test.snapshot_wake",
                Some("session-idle-wake".to_string()),
                serde_json::json!({"ok": true}),
            )
            .expect("durable event should append");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            if durable_state
                .latest_checkpoint_marker_for_owner(&app.config().daemon_id)
                .expect("marker should load")
                .sequence
                >= appended.sequence
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "snapshot scheduler did not wake after new durable event committed"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let queries_after_checkpoint = scheduler.tail_query_count();
        assert!(queries_after_checkpoint > queries_after_drain);

        // Once caught up again, the scheduler returns to zero idle polls.
        tokio::time::sleep(Duration::from_millis(140)).await;
        assert_eq!(
            scheduler.tail_query_count(),
            queries_after_checkpoint,
            "snapshot scheduler must stop polling once caught up after checkpointing"
        );

        task.abort();
        let _ = task.await;
    }
}
