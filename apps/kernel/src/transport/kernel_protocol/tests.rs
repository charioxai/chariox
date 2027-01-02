// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::agent::RemoteAgentBinding;
use crate::agent::{AgentInstance, GridPosition};
use crate::config::WorkspaceLiveSyncMode;
use crate::error::DaemonError;
use crate::local::RelayStatus;
use crate::local::RoomListSessionSummary;
use crate::local::RoomListSnapshot;
use crate::provider::RuntimeProviderRun;
use crate::runtime::projection::AgentRuntimeActivity;
use crate::runtime::projection::ProjectionMetadata;
use crate::runtime::projection::SessionSnapshotProjection;
use crate::session::WorkflowRun;
use crate::session::{
    PromptQueueItem, PromptStatus, RuntimeInteraction, RuntimeInteractionChoice,
    RuntimeInteractionChoiceStyle, RuntimeInteractionKind, RuntimeInteractionLevel, RuntimeSession,
    WorkflowRunStatus,
};
use crate::terminal::TerminalOutputKind;
use crate::terminal::TerminalOutputRecord;
use std::collections::BTreeMap;

#[test]
fn credential_vault_locked_uses_a_stable_transport_error_code() {
    let error = DaemonError::LocalTransport {
        operation: "credential_vault_locked",
        message: "Chariox vault is locked".to_string(),
    };

    let mapped = map_kernel_error(&error);

    assert_eq!(mapped.code, "credential_vault_locked");
    assert!(!mapped.retryable);
}

#[test]
fn a_leased_backing_session_refusal_keeps_its_own_code_for_clients() {
    let error = DaemonError::LeasedBackingSessionRefused {
        session_id: "backing".to_string(),
        home_session_id: "home".to_string(),
    };

    let mapped = map_kernel_error(&error);

    assert_eq!(mapped.code, "leased_backing_session_refused");
    assert!(mapped.message.contains("home"));
    assert!(!mapped.retryable);
}

#[test]
fn relay_transport_errors_keep_the_stable_local_transport_projection() {
    let error = DaemonError::RelayTransport {
        operation: "read relay peer response",
        code: "target_not_connected".to_string(),
        message: "target daemon is not connected to relay".to_string(),
        retryable: true,
    };

    let mapped = map_kernel_error(&error);

    assert_eq!(mapped.code, "local_transport_error");
    assert_eq!(mapped.message, error.to_string());
    assert!(mapped.retryable);

    let business_error = DaemonError::RelayTransport {
        operation: "read relay peer response",
        code: "leased_agent_not_found".to_string(),
        message: "worker does not have the leased agent".to_string(),
        retryable: false,
    };
    let mapped = map_kernel_error(&business_error);

    assert_eq!(mapped.code, "local_transport_error");
    assert_eq!(mapped.message, business_error.to_string());
    assert!(!mapped.retryable);
}

#[test]
fn verified_cleanup_absence_keeps_existing_wire_error_codes() {
    let error = DaemonError::RelayPeerCleanupAbsent {
        worker_kernel_id: "worker".into(),
        resource_id: "agent".into(),
        code: "leased_agent_not_found",
    };
    let local = map_kernel_error(&error);
    assert_eq!(local.code, "local_transport_error");
    assert!(!local.retryable);
}

#[test]
fn terminal_output_event_batches_stay_under_json_byte_cap() {
    let records = (0..20)
        .map(|index| TerminalOutputRecord {
            record_id: Some(index as u64),
            sequence: None,
            sequence_end: None,
            sequence_byte_lengths: Vec::new(),
            timestamp_ms: 1_000 + index as u64,
            session_id: "session-1".to_string(),
            provider_run_id: "provider-run-1".to_string(),
            agent_id: Some("agent-1".to_string()),
            prompt_id: None,
            prompt_origin: None,
            source_attachment_id: None,
            kind: TerminalOutputKind::ProviderOutput,
            merge_key: Some(format!("chunk-{index}")),
            recipient_attachment_ids: vec!["attachment-1".to_string()],
            pending_recipient_attachment_ids: vec!["attachment-1".to_string()],
            bytes: vec![b'x'; 16 * 1024],
            external_observation_metadata: None,
            replaces: false,
            continues_replacement: false,
        })
        .collect::<Vec<_>>();

    let batches = terminal_output_event_batches(records);

    assert!(batches.len() > 1);
    for batch in batches {
        assert!(terminal_output_event_json_bytes(&batch) <= MAX_TERMINAL_OUTPUT_EVENT_JSON_BYTES);
    }
}

#[test]
fn session_snapshot_frame_redacts_remote_relay_credentials() {
    let mut projection = session_snapshot_with_agent();
    let mut agent = projection.session.agents()[0].clone();
    agent.set_remote_execution(Some(RemoteAgentBinding {
        worker_kernel_id: "worker-1".to_string(),
        worker_machine_id: "machine-1".to_string(),
        execution_lease_id: "lease-1".to_string(),
        leased_agent_id: "agent-a".to_string(),
        active_worker_provider_run_id: None,
        relay_url: Some("wss://relay.example".to_string()),
        relay_token: Some("snapshot-secret".to_string()),
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
        worker_worktree_id: None,
    }));
    projection.session.set_agents(vec![agent]);
    let frame = KernelOutgoingFrame::Event {
        kernel: None,
        event_id: 1,
        event: Box::new(KernelEvent::SessionSnapshot {
            room_workflows: projection.room_workflows,
            session: Box::new(projection.session),
            provider_run: Box::new(None),
            agent_activity: Box::new(projection.agent_activity),
            agent_activity_revision: 0,
        }),
    };

    let encoded = serialize_frame(&frame).expect("session snapshot should serialize");
    let value: serde_json::Value = serde_json::from_str(&encoded).expect("valid JSON frame");
    assert!(value
        .pointer("/event/session/agents/0/remote_execution/relay_token")
        .is_none());
    assert_eq!(
        value
            .pointer("/event/session/agents/0/remote_execution/relay_url")
            .and_then(serde_json::Value::as_str),
        Some("wss://relay.example")
    );
}

#[test]
fn terminal_output_event_batch_size_accounting_matches_serialized_json() {
    let records = (0..5)
        .map(|index| TerminalOutputRecord {
            record_id: Some(index as u64),
            sequence: None,
            sequence_end: None,
            sequence_byte_lengths: Vec::new(),
            timestamp_ms: 2_000 + index as u64,
            session_id: format!("session-{index}"),
            provider_run_id: format!("provider-run-{index}"),
            agent_id: Some(format!("agent-{index}")),
            prompt_id: None,
            prompt_origin: None,
            source_attachment_id: None,
            kind: TerminalOutputKind::ProviderOutput,
            merge_key: Some(format!("chunk-{index}")),
            recipient_attachment_ids: vec!["attachment-1".to_string()],
            pending_recipient_attachment_ids: vec!["attachment-1".to_string()],
            bytes: vec![b'x'; 256 + index],
            external_observation_metadata: None,
            replaces: false,
            continues_replacement: false,
        })
        .collect::<Vec<_>>();
    let accounted_bytes =
        records
            .iter()
            .fold(empty_terminal_output_event_json_bytes(), |bytes, record| {
                let comma = usize::from(bytes != empty_terminal_output_event_json_bytes());
                bytes + terminal_output_record_json_bytes(record) + comma
            });

    assert_eq!(accounted_bytes, terminal_output_event_json_bytes(&records));
}

#[test]
fn room_list_rows_changed_event_sends_only_changed_and_removed_rows() {
    let previous = room_list_snapshot(
        "inventory-a",
        vec![
            session_summary("session-a", 1),
            session_summary("session-b", 1),
        ],
    );
    let current = room_list_snapshot(
        "inventory-b",
        vec![
            session_summary("session-a", 2),
            session_summary("session-c", 1),
        ],
    );

    let event = room_list_rows_changed_event(current, Some(&previous))
        .expect("inventory version change should produce event");

    match event {
        KernelEvent::RoomListRowsChanged {
            inventory_version,
            schema_version,
            sessions,
            removed_session_ids,
            ..
        } => {
            assert_eq!(inventory_version, "inventory-b");
            assert_eq!(schema_version, 11);
            assert_eq!(
                sessions
                    .iter()
                    .map(|session| session.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["session-a", "session-c"]
            );
            assert_eq!(removed_session_ids, vec!["session-b"]);
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn room_list_changed_event_refreshes_for_provider_accounts() {
    let previous = room_list_snapshot("inventory-a", Vec::new());
    let mut current = previous.clone();
    current.inventory_version = "inventory-b".to_string();
    current.provider_accounts.push(provider_account_profile());

    assert!(matches!(
        room_list_changed_event(&current, Some(&previous)),
        Some(KernelEvent::RoomListChanged { inventory_version })
            if inventory_version == "inventory-b"
    ));
}

#[test]
fn room_list_event_projection_tracks_full_and_row_refreshes_once() {
    let mut projection = RoomListEventProjection::default();
    let initial = room_list_snapshot("inventory-a", Vec::new());

    let initial_events = projection.project(initial.clone());
    assert_eq!(initial_events.len(), 2);
    assert!(matches!(
        initial_events.as_slice(),
        [
            KernelEvent::RoomListRowsChanged { .. },
            KernelEvent::RoomListChanged { .. }
        ]
    ));

    let mut account_changed = initial;
    account_changed.inventory_version = "inventory-b".to_string();
    account_changed
        .provider_accounts
        .push(provider_account_profile());
    let account_events = projection.project(account_changed.clone());
    assert!(matches!(
        account_events.as_slice(),
        [KernelEvent::RoomListChanged { inventory_version }]
            if inventory_version == "inventory-b"
    ));
    assert!(projection.project(account_changed).is_empty());

    let mut row_changed = room_list_snapshot("inventory-c", vec![session_summary("session-a", 1)]);
    row_changed
        .provider_accounts
        .push(provider_account_profile());
    assert!(matches!(
        projection.project(row_changed).as_slice(),
        [KernelEvent::RoomListRowsChanged { inventory_version, .. }]
            if inventory_version == "inventory-c"
    ));
}

#[test]
fn room_list_changed_event_skips_row_only_changes() {
    let previous = room_list_snapshot("inventory-a", vec![session_summary("session-a", 1)]);
    let current = room_list_snapshot("inventory-b", vec![session_summary("session-a", 2)]);

    assert!(room_list_changed_event(&current, Some(&previous)).is_none());
}

#[test]
fn room_list_rows_changed_event_sends_project_upserts_and_removals() {
    let mut previous = room_list_snapshot("inventory-a", Vec::new());
    previous.projects = vec![
        project_summary("project-a", "A"),
        project_summary("project-b", "B"),
    ];
    let mut current = room_list_snapshot("inventory-b", Vec::new());
    current.projects = vec![
        project_summary("project-a", "A renamed"),
        project_summary("project-c", "C"),
    ];

    let event = room_list_rows_changed_event(current, Some(&previous))
        .expect("project changes should produce a row event");
    match event {
        KernelEvent::RoomListRowsChanged {
            projects,
            removed_project_ids,
            ..
        } => {
            assert_eq!(
                projects
                    .iter()
                    .map(|project| project.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["project-a", "project-c"]
            );
            assert_eq!(removed_project_ids, vec!["project-b"]);
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn room_list_rows_changed_event_keeps_archived_ended_session_and_restores_it() {
    let mut active = room_list_snapshot("inventory-active", vec![session_summary("session-a", 1)]);
    active.projects = vec![project_summary("project-a", "A")];

    let mut ended = session_summary("session-a", 1);
    ended.status = crate::session::SessionStatus::Ended;
    let mut archived_project = project_summary("project-a", "A");
    archived_project.status = crate::session::RuntimeProjectStatus::Archived;
    archived_project.archived_at_ms = Some(2);
    let mut archived = room_list_snapshot("inventory-archived", vec![ended]);
    archived.projects = vec![archived_project];

    let archived_event = room_list_rows_changed_event(archived.clone(), Some(&active))
        .expect("archiving should upsert the ended drill-down row");
    match archived_event {
        KernelEvent::RoomListRowsChanged {
            sessions,
            removed_session_ids,
            projects,
            ..
        } => {
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].id, "session-a");
            assert_eq!(sessions[0].status, crate::session::SessionStatus::Ended);
            assert!(removed_session_ids.is_empty());
            assert_eq!(
                projects[0].status,
                crate::session::RuntimeProjectStatus::Archived
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let mut parked = session_summary("session-a", 1);
    parked.status = crate::session::SessionStatus::Parked;
    let mut restored = room_list_snapshot("inventory-restored", vec![parked]);
    restored.projects = vec![project_summary("project-a", "A")];
    let restored_event = room_list_rows_changed_event(restored, Some(&archived))
        .expect("restoring should upsert the parked drill-down row");
    match restored_event {
        KernelEvent::RoomListRowsChanged {
            sessions,
            removed_session_ids,
            projects,
            ..
        } => {
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].status, crate::session::SessionStatus::Parked);
            assert!(removed_session_ids.is_empty());
            assert_eq!(
                projects[0].status,
                crate::session::RuntimeProjectStatus::Active
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn room_list_rows_changed_event_skips_unchanged_rows() {
    let previous = room_list_snapshot("inventory-a", vec![session_summary("session-a", 1)]);
    let current = room_list_snapshot("inventory-b", vec![session_summary("session-a", 1)]);

    assert!(room_list_rows_changed_event(current, Some(&previous)).is_none());
}

#[test]
fn workflow_run_only_changes_can_skip_session_snapshot() {
    let previous = session_snapshot_with_workflow_status(WorkflowRunStatus::Created);
    let mut current = previous.clone();
    current
        .session
        .workflow_run_mut("workflow-run-a")
        .expect("workflow run should exist")
        .set_status(WorkflowRunStatus::Running);

    assert!(workflow_run_only_changed(&current, Some(&previous)));
    let events = workflow_run_updated_events(&current, Some(&previous));

    assert_eq!(events.len(), 1);
    match &events[0] {
        KernelEvent::WorkflowRunUpdated {
            session_id,
            workflow_run,
        } => {
            assert_eq!(session_id, "session-a");
            assert_eq!(workflow_run.id(), "workflow-run-a");
            assert_eq!(workflow_run.status(), WorkflowRunStatus::Running);
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn provider_run_only_changes_can_skip_session_snapshot() {
    let mut previous = session_snapshot_with_workflow_status(WorkflowRunStatus::Created);
    previous.provider_run = Some(RuntimeProviderRun::from_control_capability_inference(
        "provider-run-a",
        "session-a".to_string(),
        Some("agent-a".to_string()),
        "codex".to_string(),
    ));
    let mut current = previous.clone();
    current
        .provider_run
        .as_mut()
        .expect("provider run should exist")
        .mark_running();

    let event = provider_run_changed_event(&current, Some(&previous))
        .expect("provider run only change should produce event");

    match event {
        KernelEvent::ProviderRunChanged {
            session_id,
            provider_run,
        } => {
            assert_eq!(session_id, "session-a");
            let provider_run = provider_run.expect("provider run should be included");
            assert_eq!(provider_run.id(), "provider-run-a");
            assert_eq!(
                provider_run.state(),
                crate::provider::ProviderRunState::Running
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn prompt_runtime_activity_changes_can_skip_session_snapshot() {
    let previous = session_snapshot_with_agent();
    let mut current = previous.clone();
    let active_prompt = PromptQueueItem::new(
        "prompt-a",
        "attachment-a",
        "agent-a",
        "run it",
        PromptStatus::Running,
    );
    let active_prompt_value =
        serde_json::to_value(&active_prompt).expect("serialize active prompt");
    let mut session_value = serde_json::to_value(&current.session).expect("serialize session");
    session_value["prompt_runtime"] = serde_json::json!({
        "prompt_states": {
            "agent-a": {
                "active_prompt": active_prompt_value,
                "queued_prompts": [],
            },
        },
        "active_prompt": active_prompt_value,
        "queued_prompts": [],
        "scheduler_state": "Running",
    });
    current.session = serde_json::from_value(session_value).expect("deserialize session");
    current.agent_activity.insert(
        "agent-a".to_string(),
        AgentRuntimeActivity {
            status: crate::runtime::projection::AgentRuntimeStatus::Working,
            prompt_status: crate::runtime::projection::AgentPromptRuntimeStatus::Running,
            busy: true,
            active_prompt_count: 1,
            queued_prompt_count: 0,
            unread_idle_output: false,
            waiting: false,
            queued_prompt_controls: BTreeMap::new(),
            active_turn: Some(crate::runtime::projection::AgentActiveTurnProjection {
                prompt_id: "prompt-a".to_string(),
                provider_run_id: None,
                source_attachment_id: Some("attachment-a".to_string()),
                status: crate::runtime::projection::AgentPromptRuntimeStatus::Running,
                phase: crate::runtime::projection::AgentTurnRuntimePhase::Accepted,
                prompt_origin: Some(crate::session::PromptOrigin::Chariox),
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                started_at_ms: None,
            }),
            last_completed_turn: None,
            liveness: Default::default(),
        },
    );

    let event = agent_activity_changed_event(&current, Some(&previous))
        .expect("prompt runtime activity change should produce agent activity delta");

    match event {
        KernelEvent::AgentActivityChanged {
            session_id,
            agent_activity,
            ..
        } => {
            assert_eq!(session_id, "session-a");
            assert_eq!(
                agent_activity
                    .get("agent-a")
                    .expect("agent activity")
                    .prompt_status,
                crate::runtime::projection::AgentPromptRuntimeStatus::Running
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn session_metadata_only_changes_can_skip_session_snapshot() {
    let previous = session_snapshot_with_workflow_status(WorkflowRunStatus::Created);
    let mut current = previous.clone();
    current.session.set_alias(Some("daily".to_string()));
    current
        .session
        .set_workspace_live_sync_mode(Some(WorkspaceLiveSyncMode::Tracked));

    let event = session_metadata_changed_event(&current, Some(&previous))
        .expect("metadata only change should produce event");

    match event {
        KernelEvent::SessionMetadataChanged {
            session_id,
            metadata,
        } => {
            assert_eq!(session_id, "session-a");
            assert_eq!(metadata.alias.as_deref(), Some("daily"));
            assert_eq!(
                metadata.workspace_live_sync_mode,
                Some(WorkspaceLiveSyncMode::Tracked)
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn sudo_window_changes_cannot_be_hidden_by_projection_deltas() {
    let mut previous = session_snapshot_with_workflow_status(WorkflowRunStatus::Created);
    let window = crate::local::KernelSudoTurn {
        limit_grant: None,
        entry_id: "sudo:window-a".into(),
        session_id: "session-a".into(),
        agent_id: "agent-a".into(),
        owner_user_id: "local".into(),
        terminal_id: "owner-a".into(),
        requester: None,
        prompt_id: Some("work-a".into()),
        provider_run_id: Some("run-a".into()),
        task_id: Some("work-a".into()),
        duration_minutes: 60,
        expires_at_ms: Some(3_600_000),
        revision: 1,
        warning_sent: false,
        deadline: None,
        placement: None,
    };
    previous.session.set_sudo_windows(vec![window.clone()]);
    assert!(can_skip_session_snapshot(&previous, Some(&previous), true));
    for change in ["warning", "extension", "expiry"] {
        let mut current = previous.clone();
        let mut changed = window.clone();
        match change {
            "warning" => changed.warning_sent = true,
            "extension" => {
                changed.revision = 2;
                changed.expires_at_ms = Some(7_200_000);
            }
            "expiry" => {}
            _ => unreachable!(),
        }
        current.session.set_sudo_windows(if change == "expiry" {
            vec![]
        } else {
            vec![changed]
        });
        current
            .session
            .add_interaction_fixture(RuntimeInteraction::new(
                "owner-decision",
                "agent-a",
                RuntimeInteractionKind::Permission,
                RuntimeInteractionLevel::Warning,
                None,
                "Owner decision",
                vec![RuntimeInteractionChoice::new(
                    "cancel", "Cancel", "cancel", None,
                )],
                None,
                None,
                None,
            ));
        assert!(runtime_interactions_changed_event(&current, Some(&previous)).is_some());
        assert!(
            !can_skip_session_snapshot(&current, Some(&previous), true),
            "{change}: an interaction delta cannot replace the changed sudo window"
        );
    }
}

#[test]
fn runtime_interactions_only_changes_can_skip_session_snapshot() {
    let previous = session_snapshot_with_workflow_status(WorkflowRunStatus::Created);
    let mut current = previous.clone();
    current
        .session
        .add_interaction_fixture(RuntimeInteraction::new(
            "interaction-a",
            "agent-a",
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Warning,
            Some("Approve command".to_string()),
            "Allow shell command?",
            vec![
                RuntimeInteractionChoice::new(
                    "approve",
                    "Approve",
                    "approve",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "deny",
                    "Deny",
                    "deny",
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
            ],
            None,
            None,
            None,
        ));

    let event = runtime_interactions_changed_event(&current, Some(&previous))
        .expect("runtime interaction only change should produce event");

    match event {
        KernelEvent::RuntimeInteractionsChanged {
            session_id,
            active_interactions,
            ..
        } => {
            assert_eq!(session_id, "session-a");
            assert_eq!(active_interactions.len(), 1);
            let interaction = active_interactions.first().expect("interaction");
            assert_eq!(interaction.id(), "interaction-a");
            assert_eq!(interaction.agent_id(), Some("agent-a"));
            assert_eq!(interaction.kind(), RuntimeInteractionKind::Permission);
            assert_eq!(interaction.choices().len(), 2);
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

fn session_snapshot_with_agent() -> SessionSnapshotProjection {
    let mut session = RuntimeSession::new(
        "session-a",
        crate::session::ProjectId::test(),
        Some("Test".to_string()),
        "workspace-a",
        "worktree-a",
        "machine-a",
        "daemon-a",
    );
    session.set_agents(vec![AgentInstance::new(
        "agent-a",
        "agent-a",
        "session-a",
        None,
        "codex",
        Some("model".to_string()),
        None,
        Some("worktree-a".to_string()),
        GridPosition::new(0, 0, 1, 1),
    )]);
    let mut agent_activity = BTreeMap::new();
    agent_activity.insert(
        "agent-a".to_string(),
        AgentRuntimeActivity {
            status: crate::runtime::projection::AgentRuntimeStatus::Idle,
            prompt_status: crate::runtime::projection::AgentPromptRuntimeStatus::None,
            busy: false,
            active_prompt_count: 0,
            queued_prompt_count: 0,
            unread_idle_output: false,
            waiting: false,
            queued_prompt_controls: BTreeMap::new(),
            active_turn: None,
            last_completed_turn: None,
            liveness: Default::default(),
        },
    );
    SessionSnapshotProjection {
        jobs: Vec::new(),
        processes: Vec::new(),
        room_workflows: crate::runtime::projection::RoomWorkflowInventory::project(
            &session,
            crate::session::DEFAULT_LOCAL_USER_ID,
        ),
        metadata: ProjectionMetadata::new(2, 0),
        session,
        provider_run: None,
        agent_activity,
        agent_tree_revs: BTreeMap::new(),
    }
}

fn session_snapshot_with_workflow_status(status: WorkflowRunStatus) -> SessionSnapshotProjection {
    let mut session = RuntimeSession::new(
        "session-a",
        crate::session::ProjectId::test(),
        Some("Test".to_string()),
        "workspace-a",
        "worktree-a",
        "machine-a",
        "daemon-a",
    );
    let mut workflow_run = WorkflowRun::new(
        "workflow-run-a",
        "workflow-a",
        "endpoint-a",
        "node-a",
        Some("run it".to_string()),
        None,
        Vec::new(),
        Vec::new(),
    );
    workflow_run.set_status(status);
    session.create_workflow_run(workflow_run);
    SessionSnapshotProjection {
        jobs: Vec::new(),
        processes: Vec::new(),
        room_workflows: crate::runtime::projection::RoomWorkflowInventory::project(
            &session,
            crate::session::DEFAULT_LOCAL_USER_ID,
        ),
        metadata: ProjectionMetadata::new(2, 0),
        session,
        provider_run: None,
        agent_activity: BTreeMap::new(),
        agent_tree_revs: BTreeMap::new(),
    }
}

fn room_list_snapshot(
    inventory_version: &str,
    sessions: Vec<RoomListSessionSummary>,
) -> RoomListSnapshot {
    RoomListSnapshot {
        provider_accounts: Vec::new(),
        git_credentials: Vec::new(),
        assistants: Vec::new(),
        assistant_default_cleared_at_ms: None,
        schema_version: 11,
        inventory_version: inventory_version.to_string(),
        structural_version: format!("structural-{inventory_version}"),
        activity_revision: format!("activity-{inventory_version}"),
        generated_at_ms: 100,
        sessions_total: sessions.len(),
        sessions_next_cursor: None,
        sessions,
        projects: Vec::new(),
        external_provider_sessions: Vec::new(),
        external_provider_sessions_has_more: false,
        external_provider_sessions_next_cursor: None,
        relay_status: RelayStatus {
            local_daemon_protocol_version: crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            runtime_process_identity: None,
            capabilities: Vec::new(),
            configured: false,
            connected: false,
            relay_url: None,
            registration_refused: None,
            relay_token_configured: false,
            daemon_id: "daemon-1".to_string(),
            machine_id: "machine-1".to_string(),
            machine_alias: None,
            os_machine_name: None,
            machine_name_chosen: false,
        },
        remote_machines: Vec::new(),
        remote_kernels: Vec::new(),
        terminals: Vec::new(),
        launch_target: None,
    }
}

fn provider_account_profile() -> crate::account_profile::ProviderAccountProfile {
    crate::account_profile::ProviderAccountProfile {
        owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
        provider: "claude".to_string(),
        profile_id: "managed-claude".to_string(),
        label: "Managed Claude".to_string(),
        origin: crate::account_profile::ProviderAccountProfileOrigin::Linked,
        is_default: false,
        auth_state: crate::account_profile::ProviderAccountAuthState::Authenticated,
        auth_error: None,
        identity_summary: None,
        plan: Some("pro".to_string()),
        detected_provider_version: None,
        last_validated_at_ms: Some(100),
        services: Vec::new(),
        usage: crate::account_profile::ProviderAccountUsageSnapshot::unavailable(
            "managed-claude",
            "claude",
        ),
        credential_kind: None,
        credential_kind_not_reported_reason: Some(
            "provider did not report credential type".to_string(),
        ),
        materializations: Vec::new(),
        context_transfer: crate::account_profile::ProviderAccountContextTransfer::Available,
        preferred_login_method: None,
        pending_rename_peers: Vec::new(),
        claude_mode: None,
    }
}

fn session_summary(id: &str, last_used_at_ms: u64) -> RoomListSessionSummary {
    RoomListSessionSummary {
        pinned: false,
        pinned_at_ms: None,
        repository_state: None,
        id: id.to_string(),
        project_id: "project-a".to_string(),
        alias: None,
        workspace_id: "workspace-1".to_string(),
        worktree_id: "worktree-1".to_string(),
        workspace_label: None,
        directory: None,
        worktree_label: None,
        workspace_live_sync_mode: None,
        created_at_ms: 1,
        last_used_at_ms: Some(last_used_at_ms),
        last_prompt_sent_at_ms: None,
        last_activity_at_ms: last_used_at_ms,
        status: crate::session::SessionStatus::Active,
        connected_cli_count: 0,
        joined_collaborator_count: 0,
        pending_collaboration_invite_count: 0,
        activity: crate::local::RoomListSessionActivitySummary::default(),
        agents: Vec::new(),
        workflows: Vec::new(),
    }
}

fn project_summary(id: &str, name: &str) -> crate::local::RoomListProjectSummary {
    crate::local::RoomListProjectSummary {
        pinned: false,
        pinned_at_ms: None,
        id: id.to_string(),
        owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
        workspace_id: "workspace-1".to_string(),
        workspace_ids: vec!["workspace-1".to_string()],
        name: name.to_string(),
        kind: crate::session::RuntimeProjectKind::Named,
        status: crate::session::RuntimeProjectStatus::Active,
        created_at_ms: 1,
        updated_at_ms: 1,
        archived_at_ms: None,
        session_count: 0,
        last_session_activity_at_ms: None,
        joined_collaborator_count: 0,
        pending_collaboration_invite_count: 0,
    }
}

#[test]
fn mp08_mp10_terminal_workflow_updates_have_one_authoritative_stream() {
    // MP-08 / MP-10 / MP-11: the behavior landed in 435 and remains required
    // by later protocols; exact shape/version pins live in snapshot tests.
    let previous = session_snapshot_with_workflow_status(WorkflowRunStatus::Running);
    for status in [
        WorkflowRunStatus::Completed,
        WorkflowRunStatus::Failed,
        WorkflowRunStatus::Stopped,
    ] {
        let mut current = previous.clone();
        current
            .session
            .workflow_run_mut("workflow-run-a")
            .unwrap()
            .set_status(status);
        assert!(workflow_run_updated_events(&current, Some(&previous)).is_empty());
        assert!(workflow_run_updated_events(&current, None).is_empty());
    }
}

#[test]
fn user_domain_refusals_protocol_493_snapshot() {
    use crate::error::UserDomainRefusalReason as Reason;
    assert_eq!(
        crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    assert_eq!(
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        crate::test_support::expected_relay_peer_protocol_version()
    );
    let values = [
        Reason::ForeignOwner,
        Reason::StaleEpoch,
        Reason::StaleReference,
        Reason::NotGranted,
        Reason::SensitiveRequiresFocus,
    ];
    let actual: Vec<_> = values.into_iter().map(|reason|serde_json::json!({"reason":reason,"error":map_kernel_error(&DaemonError::UserDomainRefused {reason})})).collect();
    use sha2::{Digest, Sha256};
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(include_bytes!("user-domain-refusals-443.json"))
        ),
        "ddf88cefe98db351420c1ccced8eb269a22f9fed69b3e6f27625b918bf728aeb"
    );
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("user-domain-refusals-443.json")).unwrap();
    assert_eq!(serde_json::json!(actual), expected);
    // Neither unknown controller text nor a generic local error can acquire authority.
    let generic = map_kernel_error(&DaemonError::LocalTransport {
        operation: "kernel_browser",
        message: "user_domain_not_granted".into(),
    });
    assert_eq!(generic.code, "local_transport_error");
    assert!(generic.retryable);
}

// MP-08 / MP-09 / MP-10 / MP-11 A12-S02: compact task state must reach every terminal.
#[test]
fn a12_task_change_is_a_compact_projection_event() {
    let previous = session_snapshot_with_agent();
    let mut current = previous.clone();
    let task = serde_json::from_value(serde_json::json!({
        "task_id":"task", "room_id":current.session.id(), "owner_user_id":"local",
        "agent_id":"agent-a", "prompt_id":"prompt", "provider_run_id":null,
        "revision":2, "blocked_revision":0, "state":"working", "reason":"work",
        "obligations":[], "wait":null, "last_progress_at_ms":1, "correction_used":false, "pending_prompt_id":null
    }))
    .unwrap();
    current.session.set_agent_tasks(vec![task]);
    let events = session_projection_changed_events(&current, Some(&previous));
    let payloads: Vec<_> = events
        .iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .collect();
    assert!(
        payloads.iter().any(|e| e["event"] == "agent_work_updated"),
        "a changed task cannot depend on a full room snapshot"
    );
    assert!(payloads.iter().all(|e| e.get("session").is_none()));
    assert!(can_skip_session_snapshot(&current, Some(&previous), true));
    assert!(session_projection_changed_events(&current, Some(&current)).is_empty());
    // A fresh subscriber gets the current job list, even an empty one, and no task delta.
    assert!(matches!(
        session_projection_changed_events(&current, None).as_slice(),
        [KernelEvent::SessionJobsChanged { jobs, .. }] if jobs.is_empty()
    ));
}

// MP-08 / MP-10 A12-S02: both subscription writers use this shared selection.
fn review971c_task_snapshot() -> SessionSnapshotProjection {
    let mut snapshot = session_snapshot_with_agent();
    let task = serde_json::from_value(serde_json::json!({
        "task_id":"task-a", "room_id":"session-a", "owner_user_id":"local",
        "agent_id":"agent-a", "prompt_id":"prompt-a", "provider_run_id":null,
        "revision":1, "blocked_revision":0, "state":"working", "reason":"work",
        "obligations":[], "wait":null, "last_progress_at_ms":1, "correction_used":false, "pending_prompt_id":null
    }))
    .unwrap();
    snapshot.session.set_agent_tasks(vec![task]);
    snapshot
}

fn review971c_assert_full_snapshot(change: impl FnOnce(&mut SessionSnapshotProjection)) {
    let previous = review971c_task_snapshot();
    let mut current = previous.clone();
    let mut tasks = current.session.agent_tasks().to_vec();
    tasks[0].revision += 1;
    current.session.set_agent_tasks(tasks);
    change(&mut current);
    let events = session_projection_changed_events(&current, Some(&previous));
    assert!(events
        .iter()
        .any(|event| matches!(event, KernelEvent::AgentTaskUpdated { .. })));
    assert!(
        !can_skip_session_snapshot(&current, Some(&previous), !events.is_empty()),
        "a task event must not hide other session changes before advancing the subscription baseline"
    );
}

#[test]
fn review971c_task_and_prompt_queue_keep_session_snapshot() {
    review971c_assert_full_snapshot(|current| {
        current.session.mirror_agent_prompt_state(
            "agent-a",
            None,
            std::collections::VecDeque::from([PromptQueueItem::new(
                "queued",
                "attachment-a",
                "agent-a",
                "next",
                PromptStatus::Queued,
            )]),
        );
        assert_eq!(
            current
                .session
                .queued_prompts_for_agent("agent-a")
                .unwrap()
                .len(),
            1
        );
    });
}

#[test]
fn review971c_task_changes_keep_the_full_session_snapshot() {
    eprintln!("case review971c_task_and_activity_keep_session_snapshot");
    review971c_assert_full_snapshot(|current| {
        current.agent_activity.get_mut("agent-a").unwrap().busy = true;
    });
    eprintln!("case review971c_task_and_provider_run_keep_session_snapshot");
    review971c_assert_full_snapshot(|current| {
        current.provider_run = Some(RuntimeProviderRun::from_control_capability_inference(
            "run-a",
            "session-a".into(),
            Some("agent-a".into()),
            "codex".into(),
        ));
    });
    eprintln!("case review971c_task_and_metadata_keep_session_snapshot");
    review971c_assert_full_snapshot(|current| current.session.set_alias(Some("renamed".into())));
}

#[test]
fn review971c_task_and_new_agent_keep_session_snapshot() {
    review971c_assert_full_snapshot(|current| {
        let mut agents = current.session.agents().to_vec();
        agents.push(AgentInstance::new(
            "agent-b",
            "second",
            "session-a",
            None,
            "codex",
            None,
            None,
            Some("worktree-a".into()),
            GridPosition::new(0, 1, 1, 1),
        ));
        current.session.set_agents(agents);
        let mut tasks = current.session.agent_tasks().to_vec();
        let mut task = tasks[0].clone();
        task.task_id = "task-b".into();
        task.agent_id = "agent-b".into();
        tasks.push(task);
        current.session.set_agent_tasks(tasks);
    });
}

#[test]
fn review971c_task_and_interaction_keep_session_snapshot() {
    review971c_assert_full_snapshot(|current| {
        current
            .session
            .add_interaction_fixture(RuntimeInteraction::new(
                "decision",
                "agent-a",
                RuntimeInteractionKind::Permission,
                RuntimeInteractionLevel::Warning,
                None,
                "Allow?",
                vec![RuntimeInteractionChoice::new("deny", "Deny", "deny", None)],
                None,
                None,
                None,
            ));
    });
}

#[test]
fn review971c_removed_task_requires_session_snapshot() {
    let previous = review971c_task_snapshot();
    let mut current = previous.clone();
    let mut task = current.session.agent_tasks()[0].clone();
    task.task_id = "replacement".into();
    current.session.set_agent_tasks(vec![task]);
    let events = session_projection_changed_events(&current, Some(&previous));
    assert_eq!(events.len(), 1);
    assert!(!can_skip_session_snapshot(&current, Some(&previous), true));
}

#[test]
fn room_workflow_inventory_delta_uses_semantic_revision_and_explicit_empty() {
    let mut previous = session_snapshot_with_agent();
    previous
        .session
        .create_workflow(crate::session::WorkflowDefinition::new("blank", None));
    previous.room_workflows =
        crate::runtime::projection::RoomWorkflowInventory::project(&previous.session, "local");
    assert!(super::room_workflows_changed_event(&previous, None).is_none());
    assert!(super::room_workflows_changed_event(&previous, Some(&previous)).is_none());
    let mut current = previous.clone();
    current.session.remove_workflow("blank");
    current.room_workflows =
        crate::runtime::projection::RoomWorkflowInventory::project(&current.session, "local");
    let event = super::room_workflows_changed_event(&current, Some(&previous)).unwrap();
    assert_eq!(super::event_session_id(&event), Some("session-a"));
    assert_eq!(super::kernel_event_name(&event), "room_workflows_changed");
    match event {
        KernelEvent::RoomWorkflowsChanged { inventory } => assert_eq!(inventory.workflow_count, 0),
        other => panic!("unexpected event: {other:?}"),
    }
}

// MP-08 / MP-10 / MP-11: do not turn a missing account into a retry loop.
#[test]
fn missing_account_resolution_is_definitive_on_kernel_transport() {
    let error = DaemonError::LocalTransport {
        operation: "resolve account profile",
        message: "account is absent on this kernel; copy login or sign in".into(),
    };
    let mapped = map_kernel_error(&error);
    assert_eq!(mapped.code, "provider_profile_unavailable");
    assert!(!mapped.retryable);
    assert_eq!(mapped.message, error.to_string());
    let transient = DaemonError::LocalTransport {
        operation: "read account profile registry",
        message: "temporary read failure".into(),
    };
    assert!(map_kernel_error(&transient).retryable);
}

// MP-08 / MP-10 / MP-11: a missing Project is a permanent lookup miss.
#[test]
fn env_ux01_project_lookup_absence_is_not_retryable() {
    let error = crate::error::DaemonError::LocalTransport {
        operation: "project.get",
        message: "project was not found".into(),
    };
    let mapped = super::map_kernel_error(&error);
    assert_eq!(mapped.code, "local_transport_error");
    assert!(!mapped.retryable);
}

// MP-08 / MP-10 / MP-11: only definitive Project misses lose retryability.
#[test]
fn env_ux01_unrelated_transport_failures_remain_retryable() {
    let error = crate::error::DaemonError::LocalTransport {
        operation: "project.environment.get",
        message: "connection interrupted".into(),
    };
    assert!(super::map_kernel_error(&error).retryable);
}

#[test]
fn typed_command_errors_keep_their_codes() {
    eprintln!("case dictation_command_errors_keep_the_speech_service_code");
    {
        for code in [
            "dictation_bad_key",
            "dictation_vault_locked",
            "dictation_no_key",
            "dictation_quota",
            "dictation_network",
            "dictation_service_changed",
        ] {
            let error = DaemonError::RelayTransport {
                operation: "dictation",
                code: code.into(),
                message: "Safe speech-service recovery advice".into(),
                retryable: false,
            };
            let mapped = map_kernel_error(&error);
            assert_eq!(mapped.code, code);
            assert!(!mapped.retryable);
        }
    }
    eprintln!("case control_plane_refusals_keep_their_typed_boundary");
    {
        for code in [
            "control_plane_unavailable",
            "control_plane_grant_required",
            "control_plane_authorization_denied",
            "control_plane_binding_invalid",
        ] {
            let error = DaemonError::RelayTransport {
                operation: "connected control plane",
                code: code.into(),
                retryable: false,
                message: "Action required".into(),
            };
            let mapped = map_kernel_error(&error);
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.message, "Action required");
            assert!(!mapped.retryable);
        }
    }
}

// MP-08 / MP-10 / MP-11: paging metadata changes without a visible-row change.
#[test]
fn room_list_row_updates_keep_the_full_catalog_count_and_cursor_current() {
    let initial = room_list_snapshot("inventory-a", vec![session_summary("session-a", 1)]);
    let mut wire = serde_json::to_value(initial).unwrap();
    wire["sessions_total"] = serde_json::json!(10_100);
    wire["sessions_next_cursor"] = serde_json::json!("page-a");
    let previous = serde_json::from_value(wire.clone()).unwrap();
    wire["inventory_version"] = serde_json::json!("inventory-b");
    wire["sessions_total"] = serde_json::json!(10_101);
    wire["sessions_next_cursor"] = serde_json::json!("page-b");
    let current = serde_json::from_value(wire).unwrap();
    let event = room_list_rows_changed_event(current, Some(&previous))
        .expect("catalog metadata must be pushed even when the recent rows stay the same");
    let wire = serde_json::to_value(event).unwrap();
    assert_eq!(wire["sessions_total"], 10_101);
    assert_eq!(wire["sessions_next_cursor"], "page-b");
}

fn ledger_task(
    task_id: &str,
    state: &str,
    revision: u64,
) -> crate::durable_state::agent_lifecycle::AgentTaskExecution {
    serde_json::from_value(serde_json::json!({
        "task_id": task_id, "room_id": "session-a", "agent_id": "agent-a", "prompt_id": task_id,
        "provider_run_id": null, "revision": revision, "state": state, "reason": "",
        "obligations": [], "wait": null, "last_progress_at_ms": 1, "correction_used": false, "pending_prompt_id": null,
    }))
    .unwrap()
}

fn ledger_wake(state: &str) -> crate::durable_state::agent_lifecycle::AgentWake {
    serde_json::from_value(serde_json::json!({
        "id": "wake-a", "task_id": "task-a", "room_id": "session-a", "agent_id": "agent-a",
        "registration_id": "reg-a", "kind": "timer", "label": "tick", "state": state,
        "created_at_ms": 1, "verified_at_ms": 1, "next_due_ms": 9, "interval_ms": null,
        "command": [], "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null, "last_sequence": null,
        "last_delivery": null, "last_delivered_at_ms": null, "last_acknowledged_at_ms": null,
        "alerted_sequence": null,
    }))
    .unwrap()
}

#[test]
fn a_changed_agent_task_is_one_small_event_and_skips_the_full_snapshot() {
    let mut previous = session_snapshot_with_workflow_status(WorkflowRunStatus::Created);
    previous.session.set_agent_tasks(vec![
        ledger_task("task-a", "working", 1),
        ledger_task("task-b", "done", 2),
    ]);
    let mut current = previous.clone();
    current.session.set_agent_tasks(vec![
        ledger_task("task-a", "waiting", 2),
        ledger_task("task-b", "done", 2),
    ]);

    let events = session_projection_changed_events(&current, Some(&previous));

    assert!(can_skip_session_snapshot(&current, Some(&previous), true));
    match events.as_slice() {
        [KernelEvent::AgentTaskUpdated { session_id, task }] => {
            assert_eq!(
                (session_id.as_str(), task.task_id.as_str()),
                ("session-a", "task-a")
            );
            assert_eq!(task.revision, 2);
        }
        other => panic!("expected one task event, got {other:?}"),
    }
    let wire = serde_json::to_value(&events[0]).unwrap();
    assert_eq!(wire["event"], "agent_work_updated");
    assert_eq!(wire["work"]["state"], "waiting");
    // A fresh subscriber gets the current job list, even an empty one, and no task delta.
    assert!(matches!(
        session_projection_changed_events(&current, None).as_slice(),
        [KernelEvent::SessionJobsChanged { jobs, .. }] if jobs.is_empty()
    ));
}

#[test]
fn a_wake_change_or_a_vanished_task_keeps_the_full_snapshot() {
    let mut previous = session_snapshot_with_workflow_status(WorkflowRunStatus::Created);
    previous
        .session
        .set_agent_tasks(vec![ledger_task("task-a", "working", 1)]);
    previous
        .session
        .set_agent_wakes(vec![ledger_wake("scheduled")]);

    let mut woken = previous.clone();
    woken.session.set_agent_wakes(vec![ledger_wake("fired")]);
    assert!(!can_skip_session_snapshot(&woken, Some(&previous), true));

    let mut aged_out = previous.clone();
    aged_out.session.set_agent_tasks(Vec::new());
    assert!(!can_skip_session_snapshot(&aged_out, Some(&previous), true));

    assert!(can_skip_session_snapshot(
        &previous.clone(),
        Some(&previous),
        true
    ));
    assert!(!can_skip_session_snapshot(&previous, None, true));
}

// MP-08/MP-10/MP-11: a task delta covers no concurrent prompt or provider state.
#[test]
fn task_deltas_keep_concurrent_session_changes_in_the_snapshot() {
    let mut previous = session_snapshot_with_agent();
    previous
        .session
        .set_agent_tasks(vec![ledger_task("task-a", "working", 1)]);
    let mut task_only = previous.clone();
    task_only
        .session
        .set_agent_tasks(vec![ledger_task("task-a", "done", 2)]);

    let mut prompt_change = task_only.clone();
    let mut session_value = serde_json::to_value(&prompt_change.session).unwrap();
    let next_prompt = PromptQueueItem::new(
        "next-prompt",
        "attachment-a",
        "agent-a",
        "next",
        PromptStatus::Running,
    );
    session_value["prompt_states"] = serde_json::json!({"agent-a": {
        "active_prompt": next_prompt, "queued_prompts": [],
    }});
    session_value["active_prompt"] = serde_json::to_value(next_prompt).unwrap();
    session_value["scheduler_state"] = serde_json::json!("Running");
    prompt_change.session = serde_json::from_value(session_value).unwrap();

    let mut provider_change = task_only.clone();
    provider_change.provider_run = Some(RuntimeProviderRun::from_control_capability_inference(
        "provider-run-next",
        "session-a".into(),
        Some("agent-a".into()),
        "codex".into(),
    ));
    let mut metadata_change = task_only.clone();
    metadata_change.session.set_alias(Some("renamed".into()));

    for current in [provider_change, prompt_change, metadata_change] {
        assert!(
            current.session != previous.session || current.provider_run != previous.provider_run,
            "each fixture must contain a concurrent change"
        );
        assert!(session_projection_changed_events(&current, Some(&previous))
            .iter()
            .any(|event| matches!(event, KernelEvent::AgentTaskUpdated { .. })));
        assert!(
            !can_skip_session_snapshot(&current, Some(&previous), true),
            "a task event must not suppress concurrent session changes"
        );
    }
    assert!(can_skip_session_snapshot(&task_only, Some(&previous), true));
}

#[test]
fn an_ordinary_frame_is_encoded_without_a_second_json_tree() {
    let projection = session_snapshot_with_agent();
    let frame = KernelOutgoingFrame::Event {
        kernel: None,
        event_id: 1,
        event: Box::new(KernelEvent::SessionSnapshot {
            room_workflows: projection.room_workflows,
            session: Box::new(projection.session),
            provider_run: Box::new(None),
            agent_activity: Box::new(projection.agent_activity),
            agent_activity_revision: 0,
        }),
    };
    super::FRAME_VALUE_TREES.with(|n| n.set(0));

    let encoded = serialize_frame(&frame).expect("session snapshot should serialize");

    assert!(serde_json::from_str::<serde_json::Value>(&encoded).is_ok());
    assert_eq!(
        super::FRAME_VALUE_TREES.with(|n| n.get()),
        0,
        "a frame with nothing to redact built a JSON tree"
    );
}

// MP-08/MP-09/MP-10/MP-11: one agent_tree_changed per tree whose revision differs, never on attach.
#[test]
fn agent_tree_changed_is_one_event_per_changed_tree() {
    let mut before = session_snapshot_with_agent();
    before.agent_tree_revs = BTreeMap::from([("agent-a".to_string(), 5)]);
    assert!(
        agent_tree_changed_events(&before, None).is_empty(),
        "attach reads the tree itself"
    );
    assert!(agent_tree_changed_events(&before, Some(&before)).is_empty());
    let mut after = before.clone();
    after.agent_tree_revs.insert("agent-a".to_string(), 9);
    after.agent_tree_revs.insert("agent-b".to_string(), 3);
    let events = session_projection_changed_events(&after, Some(&before));
    let wires = events
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(wires.len(), 2, "{wires:?}");
    assert_eq!(wires[0]["event"], "agent_tree_changed");
    assert_eq!(wires[0]["session_id"], "session-a");
    assert_eq!(wires[0]["root"], "agent-a");
    assert_eq!(wires[0]["rev"], 9);
    assert_eq!(wires[1]["root"], "agent-b");
    assert_eq!(event_session_id(&events[0]), Some("session-a"));
    assert!(event_is_relevant_to_attachment(
        &events[0],
        "any-attachment"
    ));
}

// Snapshot projection/redaction sorts JSON keys; a direct frame must agree.
#[test]
fn turn_outcome_field_order_survives_snapshot_projection() {
    let mut projection = session_snapshot_with_agent();
    projection.agent_activity.get_mut("agent-a").unwrap().last_completed_turn = Some(serde_json::from_value(serde_json::json!({
        "turn_id": "turn-a", "prompt_id": "prompt-a", "provider_run_id": "run-a", "agent_id": "agent-a",
        "completed_at_ms": 1, "outcome": {"kind": "completed", "retryable": false, "reason": ""}
    })).unwrap());
    let frame = KernelOutgoingFrame::Event {
        kernel: None,
        event_id: 1,
        event: Box::new(KernelEvent::SessionSnapshot {
            room_workflows: projection.room_workflows,
            session: Box::new(projection.session),
            provider_run: Box::new(None),
            agent_activity: Box::new(projection.agent_activity),
            agent_activity_revision: 0,
        }),
    };
    let direct = serialize_frame(&frame).unwrap();
    let projected = serialize_frame_value(serde_json::to_value(&frame).unwrap()).unwrap();
    let outcome_json = |wire: &str| {
        let start = wire.find("\"outcome\":{").unwrap() + "\"outcome\":".len();
        wire[start..].split('}').next().unwrap().to_string()
    };
    assert_eq!(outcome_json(&direct), outcome_json(&projected));
}

#[test]
fn touched_queue_announces_activity_before_its_complete_snapshot() {
    for provider_clock in [false, true] {
        let mut previous = session_snapshot_with_agent();
        if provider_clock {
            let mut run =
                serde_json::to_value(RuntimeProviderRun::from_control_capability_inference(
                    "provider-run-a",
                    "session-a".into(),
                    Some("agent-a".into()),
                    "codex".into(),
                ))
                .unwrap();
            run["last_activity_at_ms"] = serde_json::json!(1);
            previous.provider_run = Some(serde_json::from_value(run).unwrap());
        }
        let mut current = previous.clone();
        let prompt = PromptQueueItem::new(
            "q",
            "attachment",
            "agent-a",
            "queued text",
            PromptStatus::Queued,
        );
        let mut session = serde_json::to_value(&current.session).unwrap();
        session["last_used_at_ms"] = serde_json::json!(1);
        previous.session = serde_json::from_value(session.clone()).unwrap();
        session["last_used_at_ms"] = serde_json::json!(2);
        session["queued_prompts"] = serde_json::json!([prompt]);
        session["prompt_states"] = serde_json::json!({"agent-a": {"queued_prompts": [prompt]}});
        current.session = serde_json::from_value(session).unwrap();
        assert_eq!(current.session.queued_prompts().len(), 1);
        current
            .agent_activity
            .get_mut("agent-a")
            .unwrap()
            .queued_prompt_count = 1;
        if provider_clock {
            let mut run = serde_json::to_value(current.provider_run.as_ref().unwrap()).unwrap();
            run["last_activity_at_ms"] = serde_json::json!(2);
            current.provider_run = Some(serde_json::from_value(run).unwrap());
        }
        let events =
            crate::runtime_transport::session_projection_events(&current, Some(&previous), false);
        assert!(
            matches!(
                events.first(),
                Some(KernelEvent::AgentActivityChanged { .. })
            ),
            "queue activity must precede its full snapshot"
        );
        assert!(events.iter().any(|event| matches!(event, KernelEvent::SessionSnapshot { session, .. } if session.queued_prompts().len() == 1)), "queue text must still reach every client");
    }
}

#[test]
fn a_cloud_refusal_is_retryable_only_when_cloud_calls_it_transient() {
    let refused = |code: &str| DaemonError::LocalTransport {
        operation: "cloud relay request",
        message: format!("cloud relay request failed with 429: cloud_api_code={code}: refused"),
    };
    assert!(!map_kernel_error(&refused("budget_exceeded")).retryable);
    assert!(!map_kernel_error(&refused("invalid_request")).retryable);
    assert!(map_kernel_error(&refused("capacity_exceeded")).retryable);
}

/// Row 1134: clients follow assistants on the Room list's row deltas: one that appears or changes is
/// sent whole, one that goes is named, and an unchanged list sends nothing.
#[test]
fn room_list_row_deltas_carry_assistants() {
    let assistant = |id: &str, name: &str| crate::local::AssistantView {
        assistant_id: id.into(),
        name: name.into(),
        provider: "claude".into(),
        model: None,
        account_profile: None,
        effort: None,
        is_default: true,
        default_since_ms: Some(1),
        thread: crate::local::AssistantThread {
            session_id: format!("room-{id}"),
            agent_id: format!("agent-{id}"),
        },
        machine_alias: "studio".into(),
        activity: crate::local::AssistantActivity::Idle,
        created_at_ms: 1,
    };
    let with = |inventory: &str, assistants: Vec<crate::local::AssistantView>| {
        let mut snapshot = room_list_snapshot(inventory, vec![session_summary("session-a", 1)]);
        snapshot.assistants = assistants;
        snapshot
    };
    let none = with("inventory-a", vec![]);
    let one = with("inventory-b", vec![assistant("assistant-a", "Assistant")]);
    let Some(KernelEvent::RoomListRowsChanged {
        assistants,
        removed_assistant_ids,
        sessions,
        ..
    }) = room_list_rows_changed_event(one.clone(), Some(&none))
    else {
        panic!("a new assistant is a change")
    };
    assert_eq!(
        assistants
            .iter()
            .map(|a| a.assistant_id.as_str())
            .collect::<Vec<_>>(),
        ["assistant-a"]
    );
    assert!(
        removed_assistant_ids.is_empty() && sessions.is_empty(),
        "only the assistant moved"
    );

    let renamed = with("inventory-c", vec![assistant("assistant-a", "Research")]);
    let Some(KernelEvent::RoomListRowsChanged { assistants, .. }) =
        room_list_rows_changed_event(renamed.clone(), Some(&one))
    else {
        panic!("a renamed assistant is a change")
    };
    assert_eq!(assistants[0].name, "Research");

    let Some(KernelEvent::RoomListRowsChanged {
        assistants,
        removed_assistant_ids,
        ..
    }) = room_list_rows_changed_event(with("inventory-d", vec![]), Some(&renamed))
    else {
        panic!("a deleted assistant is a change")
    };
    assert!(assistants.is_empty());
    assert_eq!(removed_assistant_ids, ["assistant-a"]);

    assert!(
        room_list_rows_changed_event(one.clone(), Some(&one)).is_none(),
        "nothing changed, nothing sent"
    );

    let mut cleared = none.clone();
    cleared.structural_version = "inventory-cleared".to_string();
    cleared.assistant_default_cleared_at_ms = Some(42_000);
    let Some(KernelEvent::RoomListRowsChanged {
        assistant_default_cleared_at_ms,
        ..
    }) = room_list_rows_changed_event(cleared.clone(), Some(&none))
    else {
        panic!("a default clear timestamp change must emit a delta")
    };
    assert_eq!(assistant_default_cleared_at_ms, Some(42_000));
    assert!(
        room_list_rows_changed_event(cleared.clone(), Some(&cleared)).is_none(),
        "unchanged clear timestamp emits no delta"
    );
}

#[test]
fn managed_context_errors_preserve_their_failure_code_and_retryability() {
    let limit = DaemonError::ManagedContext {
        code: "managed_context_copy_limit_reached",
        operation: "manage outbound transfer",
        message: "managed-context transfer concurrency limit is reached".to_string(),
        retryable: true,
    };
    let mapped = map_kernel_error(&limit);
    assert_eq!(mapped.code, "managed_context_copy_limit_reached");
    assert!(mapped.retryable);

    let creds = DaemonError::ManagedContext {
        code: "credential_free_refused",
        operation: "owner-managed context transfer",
        message: "credential-free context contains credential-bearing or unclassifiable material"
            .to_string(),
        retryable: false,
    };
    let mapped = map_kernel_error(&creds);
    assert_eq!(mapped.code, "credential_free_refused");
    assert!(!mapped.retryable);
}

#[test]
fn a_stopped_writer_is_refused_by_its_own_code_in_the_registered_words() {
    let mapped = map_kernel_error(&DaemonError::LocalTransport {
        operation: "durable_state.fenced",
        message: "durable writer requires recovery before runtime admission".into(),
    });
    assert_eq!(mapped.code, "saving_stopped");
    assert_eq!(
        Some(mapped.message.as_str()),
        crate::session::runtime_card_copy(
            "notify_person_notice_origin_agent",
            "kernel_saving_stopped_refusal"
        )
    );
    assert!(!mapped.retryable, "asking again cannot help");

    let full = map_kernel_error(&DaemonError::StorageFull { volume: None });
    assert_eq!(full.code, "storage_full", "a full disk is another state");
}

#[test]
fn room_list_event_projection_tracks_over_100_rooms_without_oversized_baseline_or_false_removals() {
    let max_event_bytes = crate::transport::perf_budget::budget("event_envelope_bytes");
    let mut projection = RoomListEventProjection::default();
    let initial_sessions = (0..120)
        .map(|index| session_summary(&format!("session-{index:03}"), 1))
        .collect::<Vec<_>>();
    let initial = room_list_snapshot("inventory-1", initial_sessions.clone());

    let initial_events = projection.project(initial);
    assert!(
        matches!(
            initial_events.as_slice(),
            [KernelEvent::RoomListChanged { inventory_version }]
                if inventory_version == "inventory-1"
        ),
        "oversized initial baseline must rely on RoomListChanged + paged snapshot rather than exceeding event_envelope_bytes: {initial_events:?}"
    );

    // Adding session-120 must emit only session-120 and never report any existing Room as removed.
    let mut with_added = initial_sessions.clone();
    with_added.push(session_summary("session-120", 1));
    let added_events = projection.project(room_list_snapshot("inventory-2", with_added.clone()));
    assert_eq!(added_events.len(), 1);
    let encoded_added = serde_json::to_vec(&added_events[0]).unwrap();
    assert!(
        encoded_added.len() <= max_event_bytes,
        "incremental event must fit event budget: {}",
        encoded_added.len()
    );
    match &added_events[0] {
        KernelEvent::RoomListRowsChanged {
            sessions,
            removed_session_ids,
            sessions_total,
            ..
        } => {
            assert_eq!(
                sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
                vec!["session-120"]
            );
            assert!(
                removed_session_ids.is_empty(),
                "displaced live Rooms must never appear in removed_session_ids"
            );
            assert_eq!(*sessions_total, 121);
        }
        other => panic!("expected RoomListRowsChanged, got {other:?}"),
    }

    // Updating an older Room beyond index 100 and deleting one specific Room emits exact changes.
    let mut after_edit = with_added;
    after_edit.retain(|s| s.id != "session-115");
    after_edit[110] = session_summary("session-110", 2);
    let edit_events = projection.project(room_list_snapshot("inventory-3", after_edit));
    assert_eq!(edit_events.len(), 1);
    match &edit_events[0] {
        KernelEvent::RoomListRowsChanged {
            sessions,
            removed_session_ids,
            sessions_total,
            ..
        } => {
            assert_eq!(
                sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
                vec!["session-110"]
            );
            assert_eq!(removed_session_ids, &vec!["session-115".to_string()]);
            assert_eq!(*sessions_total, 120);
        }
        other => panic!("expected RoomListRowsChanged, got {other:?}"),
    }
}

#[test]
fn room_list_rows_changed_events_chunks_large_live_deltas_within_event_budget() {
    let max_event_bytes = crate::transport::perf_budget::budget("event_envelope_bytes");
    let previous = room_list_snapshot(
        "inventory-a",
        (0..120)
            .map(|index| session_summary(&format!("session-{index:03}"), 1))
            .collect(),
    );
    let current = room_list_snapshot(
        "inventory-b",
        (0..120)
            .map(|index| session_summary(&format!("session-{index:03}"), 2))
            .collect(),
    );

    let mut projection = RoomListEventProjection::default();
    let _ = projection.project(previous);
    let events = projection.project(current);
    assert!(
        events.len() > 1,
        "120 changed Rooms must split across multiple bounded RoomListRowsChanged chunks"
    );
    let mut seen = std::collections::BTreeSet::new();
    for event in &events {
        let bytes = serde_json::to_vec(event).unwrap().len();
        assert!(
            bytes <= max_event_bytes,
            "every chunk must fit within event_envelope_bytes ({bytes} > {max_event_bytes})"
        );
        match event {
            KernelEvent::RoomListRowsChanged {
                inventory_version,
                sessions,
                removed_session_ids,
                sessions_total,
                ..
            } => {
                assert_eq!(inventory_version, "inventory-b");
                assert_eq!(*sessions_total, 120);
                assert!(removed_session_ids.is_empty());
                for session in sessions {
                    assert!(
                        seen.insert(session.id.clone()),
                        "duplicate session in chunk"
                    );
                }
            }
            other => panic!("expected RoomListRowsChanged chunk, got {other:?}"),
        }
    }
    assert_eq!(
        seen.len(),
        120,
        "every changed Room must appear once across chunks"
    );
}

#[test]
fn room_list_rows_changed_events_falls_back_to_room_list_changed_for_single_oversized_room() {
    let max_event_bytes = crate::transport::perf_budget::budget("event_envelope_bytes");
    let mut projection = RoomListEventProjection::default();
    let baseline = room_list_snapshot("inventory-a", vec![session_summary("session-big", 1)]);
    let _ = projection.project(baseline);

    let mut oversized = session_summary("session-big", 2);
    oversized.alias = Some("x".repeat(max_event_bytes + 1024));
    let next = room_list_snapshot("inventory-b", vec![oversized]);
    let events = projection.project(next);
    assert!(
        matches!(
            events.as_slice(),
            [KernelEvent::RoomListChanged { inventory_version }]
                if inventory_version == "inventory-b"
        ),
        "a single row over event_envelope_bytes must fall back to RoomListChanged instead of sending an oversized rows chunk: {events:?}"
    );
    let encoded = serde_json::to_vec(&events[0]).unwrap();
    assert!(encoded.len() <= max_event_bytes);
}

#[test]
fn room_list_full_vs_cut_projection_cost_at_90_and_300_rooms() {
    use std::time::Instant;

    for count in [90usize, 300usize] {
        let base_sessions = (0..count)
            .map(|index| session_summary(&format!("session-{index:03}"), 1))
            .collect::<Vec<_>>();
        let baseline = room_list_snapshot("inventory-0", base_sessions.clone());

        // Warm both projections on baseline.
        let mut cut_projection = RoomListEventProjection::default();
        let cut_base = crate::runtime::room_list_sessions::recent_snapshot(baseline.clone())
            .expect("cut baseline");
        let _ = cut_projection.project(cut_base);

        let mut full_projection = RoomListEventProjection::default();
        let _ = full_projection.project(baseline.clone());

        // Unchanged snapshot must emit nothing (0 events, 0 bytes).
        assert!(
            full_projection.project(baseline.clone()).is_empty(),
            "unchanged snapshot at {count} Rooms must send nothing"
        );

        let iterations = 50usize;
        let mut cut_bytes = 0usize;
        let mut full_bytes = 0usize;

        let cut_start = Instant::now();
        for step in 1..=iterations {
            let mut next_sessions = base_sessions.clone();
            next_sessions[0] = session_summary("session-000", (step + 1) as u64);
            let next = room_list_snapshot(&format!("inventory-{step}"), next_sessions);
            let cut = crate::runtime::room_list_sessions::recent_snapshot(next).unwrap();
            let events = cut_projection.project(cut);
            for event in &events {
                cut_bytes += serde_json::to_vec(event).unwrap().len();
            }
        }
        let cut_us = cut_start.elapsed().as_micros() / iterations as u128;

        let full_start = Instant::now();
        for step in 1..=iterations {
            let mut next_sessions = base_sessions.clone();
            next_sessions[0] = session_summary("session-000", (step + 1) as u64);
            let next = room_list_snapshot(&format!("inventory-{step}"), next_sessions);
            let events = full_projection.project(next);
            assert_eq!(events.len(), 1, "single-Room change emits one event");
            match &events[0] {
                KernelEvent::RoomListRowsChanged {
                    sessions,
                    removed_session_ids,
                    ..
                } => {
                    assert_eq!(
                        sessions.len(),
                        1,
                        "unchanged Rooms must not be sent at {count} Rooms"
                    );
                    assert!(removed_session_ids.is_empty());
                }
                other => panic!("expected RoomListRowsChanged, got {other:?}"),
            }
            full_bytes += serde_json::to_vec(&events[0]).unwrap().len();
        }
        let full_us = full_start.elapsed().as_micros() / iterations as u128;

        eprintln!(
            "row2994_cost rooms={count} cut_us_per_change={cut_us} full_us_per_change={full_us} cut_bytes_per_change={} full_bytes_per_change={}",
            cut_bytes / iterations,
            full_bytes / iterations
        );
    }
}
