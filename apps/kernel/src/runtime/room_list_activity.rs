use std::collections::HashSet;

use crate::agent::{AgentInstance, AgentState};
use crate::extension::RemoteExtensionManifestSyncState;
use crate::local::{RoomListItemActivitySummary, RoomListSessionActivitySummary};
use crate::session::{RuntimeSession, WorkflowRunStatus};

pub(crate) fn room_list_agent_activity_summary(
    session: &RuntimeSession,
    agent: &AgentInstance,
    caller_user_id: &str,
) -> RoomListItemActivitySummary {
    let active_prompt_count = usize::from(session.active_prompt_for_agent(agent.id()).is_some());
    let queued_prompt_count = session
        .queued_prompts_for_agent(agent.id())
        .map(|queued| queued.len())
        .unwrap_or(0);
    let error = agent.state() == AgentState::Error;
    let working = active_prompt_count > 0;
    let waiting_on = (!working)
        .then(|| session.agent_waiting_on(agent.id()))
        .flatten();
    RoomListItemActivitySummary {
        working,
        active_prompt_count,
        queued_prompt_count,
        error,
        unread_idle_output: active_prompt_count == 0
            && session.agent_has_unread_output(caller_user_id, agent.id()),
        waiting: waiting_on.is_some(),
        waiting_on,
    }
}

pub(crate) fn room_list_workflow_activity_summary(
    session: &RuntimeSession,
    workflow_id: &str,
) -> RoomListItemActivitySummary {
    let working = session.workflow_runs().iter().any(|run| {
        run.workflow_id() == workflow_id
            && matches!(
                run.status(),
                WorkflowRunStatus::Created
                    | WorkflowRunStatus::Running
                    | WorkflowRunStatus::Waiting
                    | WorkflowRunStatus::Completing
            )
    });
    let error = session.workflow_runs().iter().any(|run| {
        run.workflow_id() == workflow_id && matches!(run.status(), WorkflowRunStatus::Failed)
    });
    RoomListItemActivitySummary {
        working,
        active_prompt_count: 0,
        queued_prompt_count: 0,
        error,
        unread_idle_output: false,
        waiting: false,
        waiting_on: None,
    }
}

/// A4: archived agents and sub-agents are no part of a room: its agent list and its counts carry the same agents.
pub(crate) fn counted_in_room(agent: &crate::agent::AgentInstance) -> bool {
    !agent.archived() && agent.is_room_agent()
}

pub(crate) fn room_list_session_activity_summary(
    session: &RuntimeSession,
    caller_user_id: &str,
) -> RoomListSessionActivitySummary {
    let uncounted_agent_ids: HashSet<&str> = session
        .agents()
        .iter()
        .filter(|agent| !counted_in_room(agent))
        .map(|agent| agent.id())
        .collect();
    let active_prompt_agent_ids: HashSet<&str> = session
        .prompt_states()
        .iter()
        .filter(|(agent_id, state)| {
            !uncounted_agent_ids.contains(agent_id.as_str()) && state.active_prompt().is_some()
        })
        .map(|(agent_id, _)| agent_id.as_str())
        .collect();
    let active_prompt_count = active_prompt_agent_ids.len();
    let queued_prompt_count = session
        .prompt_states()
        .iter()
        .filter(|(agent_id, _)| !uncounted_agent_ids.contains(agent_id.as_str()))
        .map(|(_, state)| state.queued_prompts().len())
        .sum();
    let mut working_agent_count = session
        .agents()
        .iter()
        .filter(|agent| counted_in_room(agent))
        .filter(|agent| room_list_agent_has_active_work(agent, &active_prompt_agent_ids))
        .count();
    if working_agent_count == 0 && active_prompt_count > 0 {
        working_agent_count = 1;
    }
    let remote_agent_count = session
        .agents()
        .iter()
        .filter(|agent| counted_in_room(agent))
        .filter(|agent| agent.remote_execution().is_some())
        .count();
    let missing_worker_provider_run_count = session
        .agents()
        .iter()
        .filter(|agent| counted_in_room(agent))
        .filter(|agent| {
            let Some(remote) = agent.remote_execution() else {
                return false;
            };
            let active_worker_run_missing = remote
                .active_worker_provider_run_id
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .is_empty();
            active_worker_run_missing
                && room_list_agent_has_active_work(agent, &active_prompt_agent_ids)
        })
        .count();
    let home_proxy_extension_agents = session
        .agents()
        .iter()
        .filter(|agent| counted_in_room(agent))
        .filter(|agent| agent.remote_execution().is_some())
        .filter_map(home_proxy_extension_activity);
    RoomListSessionActivitySummary {
        pending_interaction_count: session
            .active_interactions()
            .iter()
            .filter(|interaction| interaction.is_card())
            .count(),
        agent_count: session
            .agents()
            .iter()
            .filter(|agent| counted_in_room(agent))
            .count(),
        working_agent_count,
        active_prompt_count,
        queued_prompt_count,
        error_agent_count: session
            .agents()
            .iter()
            .filter(|agent| counted_in_room(agent))
            .filter(|agent| agent.state() == AgentState::Error)
            .count(),
        remote_agent_count,
        missing_worker_provider_run_count,
        home_proxy_agent_count: home_proxy_extension_agents.clone().count(),
        remote_extension_sync_issue_count: home_proxy_extension_agents
            .clone()
            .filter(|activity| activity.sync_issue)
            .count(),
        remote_extension_pending_revoke_count: home_proxy_extension_agents
            .filter(|activity| activity.pending_revoke)
            .count(),
        unread_idle_agent_count: session
            .agents()
            .iter()
            .filter(|agent| counted_in_room(agent))
            .filter(|agent| {
                !active_prompt_agent_ids.contains(agent.id())
                    && session.agent_has_unread_output(caller_user_id, agent.id())
            })
            .count(),
        waiting_agent_count: session
            .agents()
            .iter()
            .filter(|agent| counted_in_room(agent))
            .filter(|agent| {
                !active_prompt_agent_ids.contains(agent.id())
                    && session.agent_is_waiting(agent.id())
            })
            .count(),
    }
}

fn room_list_agent_has_active_work(
    agent: &AgentInstance,
    active_prompt_agent_ids: &HashSet<&str>,
) -> bool {
    active_prompt_agent_ids.contains(agent.id())
}

#[derive(Debug, Clone, Copy)]
struct HomeProxyExtensionActivity {
    sync_issue: bool,
    pending_revoke: bool,
}

fn home_proxy_extension_activity(agent: &AgentInstance) -> Option<HomeProxyExtensionActivity> {
    let active_home_proxy_grant = !agent.extension_grants().is_empty();
    let pending_revoke = agent
        .remote_extension_manifest_sync()
        .and_then(|status| status.pending_revoke)
        .unwrap_or(false);
    if !active_home_proxy_grant && !pending_revoke {
        return None;
    }
    let sync_issue = match agent.remote_extension_manifest_sync() {
        None => true,
        Some(status) => {
            pending_revoke
                || matches!(
                    status.state,
                    RemoteExtensionManifestSyncState::Failed
                        | RemoteExtensionManifestSyncState::Stale
                )
        }
    };
    Some(HomeProxyExtensionActivity {
        sync_issue,
        pending_revoke,
    })
}

#[cfg(test)]
mod tests {
    use crate::agent::{AgentInstance, AgentState, GridPosition, RemoteAgentBinding};
    use crate::extension::{
        ExtensionGrant, ExtensionKind, RemoteExtensionManifestSyncState,
        RemoteExtensionManifestSyncStatus,
    };
    use crate::runtime::room_list_activity::{
        room_list_agent_activity_summary, room_list_session_activity_summary,
        room_list_workflow_activity_summary,
    };
    use crate::session::{
        PromptQueueItem, PromptStatus, RuntimeSession, WorkflowRun, WorkflowRunStatus,
    };

    fn session_with_agents(agents: Vec<AgentInstance>) -> RuntimeSession {
        let mut session = RuntimeSession::new(
            "session",
            crate::session::ProjectId::test(),
            None,
            "/repo",
            "/repo",
            "machine",
            "daemon",
        );
        session.set_agents(agents);
        session
    }

    fn agent(id: &str, state: AgentState, processing: bool) -> AgentInstance {
        let mut agent = AgentInstance::new(
            id,
            id,
            "session",
            None,
            "codex",
            None,
            None,
            None,
            GridPosition::new(0, 0, 1, 1),
        );
        agent.set_state(state);
        agent.set_processing(processing);
        agent
    }

    fn home_proxy_agent(
        id: &str,
        grant_kind: ExtensionKind,
        sync: Option<RemoteExtensionManifestSyncStatus>,
    ) -> AgentInstance {
        let mut agent = remote_agent(id, AgentState::Idle, false, Some("worker-run"));
        agent.grant_extension(ExtensionGrant {
            kind: grant_kind,
            name: format!("{id}-extension"),
            environment: None,
            credential: None,
            max_safety: None,
        });
        agent.set_remote_extension_manifest_sync(sync);
        agent
    }

    fn remote_agent(
        id: &str,
        state: AgentState,
        processing: bool,
        run_id: Option<&str>,
    ) -> AgentInstance {
        let mut agent = agent(id, state, processing);
        agent.set_remote_execution(Some(RemoteAgentBinding {
            worker_kernel_id: "worker-kernel".to_string(),
            worker_machine_id: "worker-machine".to_string(),
            execution_lease_id: format!("lease-{id}"),
            leased_agent_id: format!("leased-{id}"),
            active_worker_provider_run_id: run_id.map(str::to_string),
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        }));
        agent
    }

    fn session_with_queued_prompt_state(agent_id: &str, agent: AgentInstance) -> RuntimeSession {
        let session = session_with_agents(vec![agent]);
        let mut serialized = serde_json::to_value(&session).expect("session should serialize");
        serialized["prompt_states"] = serde_json::json!({
            agent_id: {
                "queued_prompts": [PromptQueueItem::new(
                    "queued-1",
                    "attachment-1",
                    agent_id,
                    "queued prompt",
                    PromptStatus::Queued,
                )],
            },
        });
        serde_json::from_value(serialized).expect("session with queued prompt should deserialize")
    }

    fn session_with_active_prompt_state(agent_id: &str, agent: AgentInstance) -> RuntimeSession {
        session_with_active_prompt_states(vec![agent_id], vec![agent])
    }

    fn session_with_active_prompt_states(
        agent_ids: Vec<&str>,
        agents: Vec<AgentInstance>,
    ) -> RuntimeSession {
        let session = session_with_agents(agents);
        let mut serialized = serde_json::to_value(&session).expect("session should serialize");
        let prompt_states = agent_ids
            .into_iter()
            .map(|agent_id| {
                (
                    agent_id.to_string(),
                    serde_json::json!({
                        "active_prompt": PromptQueueItem::new(
                            format!("active-{agent_id}"),
                            format!("attachment-{agent_id}"),
                            agent_id,
                            "active prompt",
                            PromptStatus::Running,
                        ),
                    }),
                )
            })
            .collect::<serde_json::Map<String, serde_json::Value>>();
        serialized["prompt_states"] = serde_json::Value::Object(prompt_states);
        serde_json::from_value(serialized).expect("session with active prompt should deserialize")
    }

    #[test]
    fn mp08_mp10_mp11_unattached_utility_review_is_visible_without_provider_work() {
        let mut session = session_with_agents(vec![agent("agent-1", AgentState::Idle, false)]);
        session.add_interaction_fixture(crate::session::RuntimeInteraction::new(
            "review",
            "agent-1",
            crate::session::RuntimeInteractionKind::Choice,
            crate::session::RuntimeInteractionLevel::Info,
            Some("Ready to move Project".into()),
            "Review Project setup",
            vec![],
            None,
            None,
            None,
        ));
        let summary =
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID);
        assert_eq!(session.attachment_ids().len(), 0);
        assert_eq!(summary.pending_interaction_count, 1);
        assert_eq!(summary.active_prompt_count, 0);
        assert_eq!(summary.working_agent_count, 0);
    }

    #[test]
    fn room_list_activity_excludes_pane_status_and_hidden_interactions() {
        let mut session = session_with_agents(vec![agent("agent-1", AgentState::Idle, false)]);
        session.add_interaction_fixture(
            crate::session::RuntimeInteraction::for_kernel_operation(
                "agent-deadline-ended-agent-1-1",
                "agent-deadline-ended-agent-1-1",
                "Agent time limit ended",
                "agent-1's time limit ended.",
                vec![],
            )
            .with_pane_status()
            .with_related_agent_id("agent-1".to_string()),
        );
        session.add_interaction_fixture(
            crate::session::RuntimeInteraction::for_kernel_operation(
                "usage-limit-agent-1-1",
                "usage-limit-agent-1-1",
                "Usage limit reached",
                "Paused until reset.",
                vec![],
            )
            .hidden()
            .with_related_agent_id("agent-1".to_string()),
        );
        let summary =
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID);
        assert_eq!(summary.pending_interaction_count, 0);
    }
    #[test]
    fn agent_activity_ignores_legacy_working_processing_state() {
        let idle = agent("idle", AgentState::Idle, false);
        let working = agent("working", AgentState::Working, false);
        let processing = agent("processing", AgentState::Idle, true);
        let error = agent("error", AgentState::Error, false);
        let session = session_with_agents(vec![
            idle.clone(),
            working.clone(),
            processing.clone(),
            error.clone(),
        ]);

        assert!(
            !room_list_agent_activity_summary(
                &session,
                &idle,
                crate::session::DEFAULT_LOCAL_USER_ID
            )
            .working
        );
        assert!(
            !room_list_agent_activity_summary(
                &session,
                &working,
                crate::session::DEFAULT_LOCAL_USER_ID
            )
            .working
        );
        assert!(
            !room_list_agent_activity_summary(
                &session,
                &processing,
                crate::session::DEFAULT_LOCAL_USER_ID
            )
            .working
        );
        assert!(
            room_list_agent_activity_summary(
                &session,
                &error,
                crate::session::DEFAULT_LOCAL_USER_ID
            )
            .error
        );
    }

    // MP-08/MP-09/MP-10/MP-11 A4: a room's counts are its own agents, never its sub-agents.
    #[test]
    fn room_counts_leave_sub_agents_out() {
        let mut worker = agent("worker", AgentState::Error, true);
        worker.set_parent_agent(Some(crate::agent::AgentRef::local("root")));
        let session = session_with_agents(vec![agent("root", AgentState::Idle, false), worker]);

        let summary =
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID);

        assert_eq!(summary.agent_count, 1);
        assert_eq!(summary.working_agent_count, 0);
        assert_eq!(summary.error_agent_count, 0);
    }

    #[test]
    fn agent_activity_tracks_active_prompt_state_as_working() {
        let session = session_with_active_prompt_state(
            "agent-1",
            agent("agent-1", AgentState::Working, true),
        );
        let agent = session
            .agents()
            .iter()
            .find(|agent| agent.id() == "agent-1")
            .expect("agent exists");

        let summary = room_list_agent_activity_summary(
            &session,
            agent,
            crate::session::DEFAULT_LOCAL_USER_ID,
        );

        assert!(summary.working);
        assert_eq!(summary.active_prompt_count, 1);
        assert_eq!(summary.queued_prompt_count, 0);
    }

    #[test]
    fn agent_activity_treats_queued_prompt_state_as_queued_not_working() {
        let session = session_with_queued_prompt_state(
            "agent-1",
            agent("agent-1", AgentState::Working, true),
        );
        let agent = session
            .agents()
            .iter()
            .find(|agent| agent.id() == "agent-1")
            .expect("agent exists");

        let summary = room_list_agent_activity_summary(
            &session,
            agent,
            crate::session::DEFAULT_LOCAL_USER_ID,
        );

        assert!(!summary.working);
        assert_eq!(summary.active_prompt_count, 0);
        assert_eq!(summary.queued_prompt_count, 1);
    }

    #[test]
    fn workflow_activity_tracks_active_and_failed_runs() {
        let mut active_session = session_with_agents(Vec::new());
        active_session.create_workflow_run(WorkflowRun::new(
            "run-1",
            "workflow",
            "endpoint",
            "node",
            None,
            None,
            Vec::new(),
            Vec::new(),
        ));
        assert!(room_list_workflow_activity_summary(&active_session, "workflow").working);
        assert!(!room_list_workflow_activity_summary(&active_session, "workflow").error);

        let mut failed_session = session_with_agents(Vec::new());
        let mut failed = WorkflowRun::new(
            "run-2",
            "workflow",
            "endpoint",
            "node",
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        failed.set_status(WorkflowRunStatus::Failed);
        failed_session.create_workflow_run(failed);
        assert!(!room_list_workflow_activity_summary(&failed_session, "workflow").working);
        assert!(room_list_workflow_activity_summary(&failed_session, "workflow").error);
    }

    #[test]
    fn session_activity_summarizes_agent_counts() {
        let session = session_with_agents(vec![
            agent("working", AgentState::Working, false),
            agent("processing", AgentState::Idle, true),
            agent("error", AgentState::Error, false),
        ]);

        let summary =
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID);
        assert_eq!(summary.agent_count, 3);
        assert_eq!(summary.working_agent_count, 0);
        assert_eq!(summary.error_agent_count, 1);
        assert_eq!(summary.active_prompt_count, 0);
        assert_eq!(summary.queued_prompt_count, 0);
    }

    #[test]
    fn session_activity_treats_queued_prompt_state_as_queued_not_working() {
        let session = session_with_queued_prompt_state(
            "agent-1",
            agent("agent-1", AgentState::Working, true),
        );

        let summary =
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID);

        assert_eq!(summary.working_agent_count, 0);
        assert_eq!(summary.active_prompt_count, 0);
        assert_eq!(summary.queued_prompt_count, 1);
    }

    #[test]
    fn session_activity_ignores_legacy_top_level_prompt_without_agent_state() {
        let session = session_with_agents(vec![agent("agent-1", AgentState::Idle, false)]);
        let mut serialized = serde_json::to_value(&session).expect("session should serialize");
        serialized["active_prompt"] = serde_json::to_value(PromptQueueItem::new(
            "legacy-prompt",
            "attachment-1",
            "agent-1",
            "legacy prompt",
            PromptStatus::Running,
        ))
        .expect("prompt should serialize");
        let restored: RuntimeSession =
            serde_json::from_value(serialized).expect("legacy session should deserialize");

        assert!(restored.has_active_prompt());
        assert!(restored.active_prompt_for_agent("agent-1").is_none());
        let agent = restored
            .agents()
            .iter()
            .find(|agent| agent.id() == "agent-1")
            .expect("agent exists");
        assert_eq!(
            room_list_agent_activity_summary(
                &restored,
                agent,
                crate::session::DEFAULT_LOCAL_USER_ID
            )
            .active_prompt_count,
            0
        );

        let summary =
            room_list_session_activity_summary(&restored, crate::session::DEFAULT_LOCAL_USER_ID);
        assert_eq!(summary.working_agent_count, 0);
        assert_eq!(summary.active_prompt_count, 0);
        assert_eq!(summary.queued_prompt_count, 0);
    }

    #[test]
    fn session_activity_summarizes_remote_worker_run_blockers() {
        let session = session_with_active_prompt_states(
            vec!["remote-working-missing", "remote-processing-empty"],
            vec![
                remote_agent("remote-working-missing", AgentState::Working, false, None),
                remote_agent("remote-processing-empty", AgentState::Idle, true, Some("")),
                remote_agent("remote-idle-missing", AgentState::Idle, false, None),
                remote_agent(
                    "remote-working-ready",
                    AgentState::Working,
                    false,
                    Some("worker-run"),
                ),
                agent("local-working", AgentState::Working, false),
            ],
        );

        let summary =
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID);
        assert_eq!(summary.remote_agent_count, 4);
        assert_eq!(summary.missing_worker_provider_run_count, 2);
    }

    #[test]
    fn session_activity_summarizes_home_proxy_sync_blockers() {
        let pending_revoke = RemoteExtensionManifestSyncStatus {
            state: RemoteExtensionManifestSyncState::Pending,
            manifest_hash: Some("hash-revoke".to_string()),
            last_attempted_at_ms: None,
            last_synced_at_ms: None,
            last_error: None,
            pending_revoke: Some(true),
        };
        let mut stale = RemoteExtensionManifestSyncStatus::synced("hash-stale".to_string());
        stale.state = RemoteExtensionManifestSyncState::Stale;
        let session = session_with_agents(vec![
            home_proxy_agent(
                "synced-script",
                ExtensionKind::Script,
                Some(RemoteExtensionManifestSyncStatus::synced(
                    "hash-script".to_string(),
                )),
            ),
            home_proxy_agent("missing-connector", ExtensionKind::Connector, None),
            home_proxy_agent("stale-mcp", ExtensionKind::Mcp, Some(stale)),
            {
                let mut agent =
                    remote_agent("revoked", AgentState::Idle, false, Some("worker-run"));
                agent.set_remote_extension_manifest_sync(Some(pending_revoke));
                agent
            },
        ]);

        let summary =
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID);
        assert_eq!(summary.remote_agent_count, 4);
        assert_eq!(summary.home_proxy_agent_count, 4);
        assert_eq!(summary.remote_extension_sync_issue_count, 3);
        assert_eq!(summary.remote_extension_pending_revoke_count, 1);
    }

    #[test]
    fn idle_provider_output_projects_unread_until_acknowledged() {
        let mut session = session_with_agents(vec![agent("agent-1", AgentState::Idle, false)]);
        assert!(session.note_agent_output_sequence("agent-1", 41));

        let agent = session
            .agents()
            .iter()
            .find(|agent| agent.id() == "agent-1")
            .expect("agent exists");
        let summary = room_list_agent_activity_summary(
            &session,
            agent,
            crate::session::DEFAULT_LOCAL_USER_ID,
        );
        assert!(summary.unread_idle_output);
        assert_eq!(
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID)
                .unread_idle_agent_count,
            1
        );

        assert!(
            session.acknowledge_agent_output_seen(crate::session::DEFAULT_LOCAL_USER_ID, "agent-1")
        );
        let agent = session
            .agents()
            .iter()
            .find(|agent| agent.id() == "agent-1")
            .expect("agent exists");
        assert!(
            !room_list_agent_activity_summary(
                &session,
                agent,
                crate::session::DEFAULT_LOCAL_USER_ID
            )
            .unread_idle_output
        );
    }

    #[test]
    fn focused_provider_output_projects_unread_until_client_acknowledges_seen() {
        let mut session = session_with_agents(vec![agent("agent-1", AgentState::Idle, false)]);
        session.set_focused_agent(Some("agent-1".to_string()));

        assert!(session.note_agent_output_sequence("agent-1", 41));

        let agent = session
            .agents()
            .iter()
            .find(|agent| agent.id() == "agent-1")
            .expect("agent exists");
        assert!(
            room_list_agent_activity_summary(
                &session,
                agent,
                crate::session::DEFAULT_LOCAL_USER_ID
            )
            .unread_idle_output
        );
        assert_eq!(
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID)
                .unread_idle_agent_count,
            1
        );

        assert!(
            session.acknowledge_agent_output_seen(crate::session::DEFAULT_LOCAL_USER_ID, "agent-1")
        );
        assert_eq!(
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID)
                .unread_idle_agent_count,
            0
        );
    }

    #[test]
    fn unfocused_finished_output_projects_unread_until_agent_is_seen() {
        let mut session = session_with_agents(vec![
            agent("agent-1", AgentState::Idle, false),
            agent("agent-2", AgentState::Idle, false),
        ]);
        session.set_focused_agent(Some("agent-1".to_string()));

        assert!(session.note_agent_output_sequence("agent-2", 41));

        assert_eq!(
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID)
                .unread_idle_agent_count,
            1
        );
        assert!(
            session.acknowledge_agent_output_seen(crate::session::DEFAULT_LOCAL_USER_ID, "agent-2")
        );
        assert_eq!(
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID)
                .unread_idle_agent_count,
            0
        );
    }

    #[test]
    fn row_1396_waiting_agent_projects_waiting_on_for_process_timer_source_and_card() {
        use crate::durable_state::agent_lifecycle::{
            AgentObligation, AgentTaskExecution, AgentWait, AgentWake, ExecutionState,
        };
        use crate::runtime::projection::AgentWaitKind;
        use crate::session::{
            RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
            RuntimeInteractionLevel,
        };

        let mut helper = agent("sub-1", AgentState::Idle, false);
        helper.set_alias(Some("helper".to_string()));
        helper.set_parent_agent(Some(crate::agent::AgentRef::local("delegator")));

        let mut session = session_with_agents(vec![
            agent("builder", AgentState::Idle, false),
            agent("timed", AgentState::Idle, false),
            agent("delegator", AgentState::Idle, false),
            helper,
            agent("blocked-card", AgentState::Idle, false),
            agent("busy", AgentState::Working, true),
        ]);

        let wake = |id: &str, agent_id: &str, kind: &str, label: &str, created: u64| AgentWake {
            id: id.into(),
            task_id: format!("task-{agent_id}"),
            room_id: "session".into(),
            agent_id: agent_id.into(),
            registration_id: format!("reg-{id}"),
            kind: kind.into(),
            label: label.into(),
            state: "running".into(),
            created_at_ms: created,
            verified_at_ms: Some(created),
            next_due_ms: (kind == "timer").then_some(created + 60_000),
            interval_ms: None,
            command: if kind == "process" {
                vec!["cargo".into(), "build".into(), "--release".into()]
            } else {
                Vec::new()
            },
            match_text: None,
            matched_at_ms: None,
            pid: (kind == "process").then_some(4242),
            exit_code: None,
            summary: String::new(),
            detail: serde_json::Value::Null,
            fire_count: 0,
            missed_fires: 0,
            last_fired_at_ms: None,
            last_sequence: None,
            last_delivery: None,
            last_delivered_at_ms: None,
            last_acknowledged_at_ms: None,
            alerted_sequence: None,
        };

        session.set_agent_wakes(vec![
            wake(
                "w-build",
                "builder",
                "process",
                "cargo build --release",
                10_000,
            ),
            wake("w-timer", "timed", "timer", "check deploy", 20_000),
            wake("w-busy", "busy", "process", "background job", 15_000),
        ]);
        session.set_agent_tasks(vec![AgentTaskExecution {
            goal: None,
            task_id: "task-delegator".into(),
            room_id: "session".into(),
            owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            agent_id: "delegator".into(),
            prompt_id: "p-del".into(),
            provider_run_id: None,
            revision: 1,
            blocked_revision: 0,
            state: ExecutionState::Waiting,
            reason: "waiting for helper".into(),
            owner_action: None,
            question_reply: None,
            unblock: None,
            obligations: vec![AgentObligation {
                id: "ob-1".into(),
                kind: "delegate".into(),
                resource_id: Some("sub-1".into()),
                completion_task_id: Some("task-sub-1".into()),
                status: "open".into(),
                dispatch_state: "dispatched".into(),
            }],
            wait: Some(AgentWait {
                registration_ids: vec!["reg-sub-1".into()],
                deadline_ms: Some(90_000),
                started_at_ms: 30_000,
                inbox_cursor: 0,
                last_checked_at_ms: 30_000,
            }),
            last_progress_at_ms: 30_000,
            correction_used: false,
            pending_prompt_id: None,
        }]);
        session.add_interaction_fixture(RuntimeInteraction::new(
            "card-1",
            "blocked-card",
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Info,
            Some("Approve deploy".into()),
            "Approve deploy?",
            vec![RuntimeInteractionChoice::new("yes", "Yes", "yes", None)],
            None,
            None,
            None,
        ));
        session.mirror_agent_prompt_state(
            "busy",
            Some(PromptQueueItem::new(
                "p-busy",
                "att-1",
                "busy",
                "run",
                PromptStatus::Running,
            )),
            Default::default(),
        );

        let find = |id: &str| {
            let a = session.agents().iter().find(|a| a.id() == id).unwrap();
            room_list_agent_activity_summary(&session, a, crate::session::DEFAULT_LOCAL_USER_ID)
        };

        let builder = find("builder");
        assert!(!builder.working && builder.waiting);
        let builder_wait = builder.waiting_on.expect("process wake waiting_on");
        assert_eq!(builder_wait.kind, AgentWaitKind::BackgroundCommand);
        assert_eq!(builder_wait.detail, "cargo build --release");
        assert_eq!(builder_wait.since_ms, 10_000);
        assert_eq!(builder_wait.due_at_ms, None);

        let timed = find("timed");
        assert!(timed.waiting);
        let timed_wait = timed.waiting_on.expect("timer wake waiting_on");
        assert_eq!(timed_wait.kind, AgentWaitKind::Timer);
        assert_eq!(timed_wait.detail, "check deploy");
        assert_eq!(timed_wait.since_ms, 20_000);
        assert_eq!(timed_wait.due_at_ms, Some(80_000));

        let delegator = find("delegator");
        assert!(delegator.waiting);
        let del_wait = delegator.waiting_on.expect("delegate waiting_on");
        assert_eq!(del_wait.kind, AgentWaitKind::Source);
        assert_eq!(del_wait.detail, "sub-agent helper");
        assert_eq!(del_wait.since_ms, 30_000);

        let card = find("blocked-card");
        assert!(card.waiting);
        let card_wait = card.waiting_on.expect("card waiting_on");
        assert_eq!(card_wait.kind, AgentWaitKind::Card);
        assert_eq!(card_wait.detail, "Approve deploy");

        let busy = find("busy");
        assert!(busy.working);
        assert!(!busy.waiting);
        assert!(busy.waiting_on.is_none());

        let room =
            room_list_session_activity_summary(&session, crate::session::DEFAULT_LOCAL_USER_ID);
        assert_eq!(room.waiting_agent_count, 4);
    }
}
