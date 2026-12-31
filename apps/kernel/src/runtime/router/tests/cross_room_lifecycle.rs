// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Cross-room agent lifecycle: closing or archiving a Room, Project, or Assistant leaves agents
//! started in other Rooms alive with a dormant creator edge and hands any held cards up to the
//! person. Deleting an already closed/archived Room clears only that edge; deleting an active
//! Room or Assistant still takes its cross-room agents along.

use super::*;
use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
use crate::local::{
    ArchiveProjectRequest, AssistantsResult, DeleteSessionRequest, EndSessionRequest,
    RestoreProjectRequest, RestoreSessionRequest, SetAgentParentRequest, UpdateAgentConfigRequest,
};
use crate::provider::AgentPermissionLevel;
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
    RuntimeInteractionKind, RuntimeInteractionLevel,
};

fn held_cards(router: &CommandRouter, room_id: &str) -> std::collections::HashSet<String> {
    let owned = &router.runtime_state.owned;
    let room = owned.session_store.get_session(room_id).unwrap();
    owned.cards_agents_hold([&room])
}

async fn person_inbox_ids(
    router: &CommandRouter,
    room_id: &str,
) -> std::collections::HashSet<String> {
    let request = LocalDaemonRequest::GetPersonInbox(crate::local::GetPersonInboxRequest);
    match dispatch_as_owner(router, request).await.unwrap() {
        LocalDaemonResponse::PersonInbox { cards, .. } => cards
            .into_iter()
            .filter(|card| card.session_id == room_id)
            .map(|card| card.card_id)
            .collect(),
        other => panic!("expected the Inbox, got {other:?}"),
    }
}

fn test_config_in(home: &crate::test_support::TestTempDir) -> DaemonConfig {
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.join("config.toml");
    config.user_config.state.path = Some(home.join("state.db").display().to_string());
    config.user_config.history.operational.path =
        Some(home.join("operational.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(home.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(home.join("operational-artifacts.db").display().to_string());
    config
}

async fn reboot_after_owner_release(config: DaemonConfig) -> DaemonApp {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        match DaemonApp::bootstrap(config.clone()) {
            Ok(app) => return app,
            Err(DaemonError::LocalTransport {
                operation: "durable_state.acquire_owner",
                message,
            }) if message == "durable state is already owned by another kernel"
                && tokio::time::Instant::now() < deadline =>
            {
                tokio::task::yield_now().await;
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            Err(error) => panic!("daemon should reboot after owner release: {error}"),
        }
    }
}

async fn dispatch_as_owner(
    router: &CommandRouter,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let mut command = KernelCommand::from_local_request(
        format!("cross-room-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    command.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "cross-room")
        .await;
    router.dispatch(command, request).await
}

async fn set_agent_yolo(router: &CommandRouter, room_id: &str, agent_id: &str) {
    dispatch_as_owner(
        router,
        LocalDaemonRequest::UpdateAgentConfig(UpdateAgentConfigRequest {
            session_id: room_id.to_string(),
            agent_id: agent_id.to_string(),
            instructions: None,
            max_context_tokens: None,
            clear_max_context_tokens: false,
            execution_mode: None,
            clear_execution_mode: false,
            permission_level: Some(AgentPermissionLevel::Yolo),
            clear_permission_level: false,
            workspace_id: None,
            clear_workspace_id: false,
            worktree_id: None,
            clear_worktree_id: false,
            reason: None,
            usage_limit: None,
        }),
    )
    .await
    .expect("setting yolo permission level must succeed");
}

fn agent_choice_card(id: &str, agent_id: &str) -> RuntimeInteraction {
    RuntimeInteraction::new(
        id,
        agent_id,
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Warning,
        Some("Run tool".to_string()),
        "May I run this command?",
        vec![RuntimeInteractionChoice::new(
            "allow",
            "Allow",
            "allow",
            Some(RuntimeInteractionChoiceStyle::Primary),
        )],
        None,
        None,
        None,
    )
}

fn record_working_task(
    router: &CommandRouter,
    owner: &str,
    room_id: &str,
    agent_id: &str,
    prompt_id: &str,
) {
    router
        .runtime_state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: owner.into(),
            room: room_id.into(),
            agent: agent_id.into(),
            prompt: prompt_id.into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .expect("recording working task should succeed");
}

#[tokio::test]
async fn closing_room_keeps_other_room_children_grandchildren_and_working_child_and_hands_cards_to_person(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-close-normal");
    let wt_a = home.join("wt-close-a");
    let wt_z = wt_a.join("wt-close-z");
    std::fs::create_dir_all(&wt_a).unwrap();
    std::fs::create_dir_all(&wt_z).unwrap();
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_a.to_string_lossy(),
            wt_a.to_string_lossy(),
        ))
        .unwrap();

    let (room_z, bystander_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_z.to_string_lossy(),
            wt_z.to_string_lossy(),
        ))
        .unwrap();

    // Child Q, grandchild G (sub-agent of Q inside Room Z), and actively Working child W.
    let child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("child-q")
                .with_parent(&parent_p),
        )
        .unwrap();
    let grandchild_g = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("grandchild-g")
                .with_parent(&child_q),
        )
        .unwrap();
    let working_w = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("working-w")
                .with_parent(&parent_p),
        )
        .unwrap();
    assert_eq!(child_q.parent_room_id(), Some(room_a.id()));
    assert_eq!(working_w.parent_room_id(), Some(room_a.id()));
    let _ = launch_test_provider(
        &mut app,
        room_a.id(),
        parent_p.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let _ = launch_test_provider(
        &mut app,
        room_z.id(),
        child_q.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    set_agent_yolo(&router, room_a.id(), parent_p.id()).await;
    record_working_task(
        &router,
        room_z.owner_user_id(),
        room_z.id(),
        working_w.id(),
        "task-w-live",
    );

    // Raise an open card for Q while Room A is still active: parent P (Yolo) holds it.
    let card_before_id = "card-held-by-p-before-close";
    let _rx_before = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            room_z.id(),
            agent_choice_card(card_before_id, child_q.id()),
        )
        .await
        .expect("creating interaction for Q should succeed");
    assert!(
        held_cards(&router, room_z.id()).contains(card_before_id),
        "while Room A is active, Yolo parent P holds Q's open card"
    );
    assert!(
        !person_inbox_ids(&router, room_z.id())
            .await
            .contains(card_before_id),
        "P's held card must stay out of the person's Inbox"
    );

    // 1. Close / archive Room A via EndSession.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: room_a.id().to_string(),
        }),
    )
    .await
    .expect("closing Room A must succeed");

    // Open card previously held by P must immediately hand up to the person.
    assert!(
        !held_cards(&router, room_z.id()).contains(card_before_id),
        "closing Room A must hand P's held card up to the person immediately"
    );
    assert!(
        person_inbox_ids(&router, room_z.id())
            .await
            .contains(card_before_id),
        "the person's Inbox must receive the held card immediately on close"
    );

    // Running the orphan sweep must end 0 agents in Room Z.
    assert_eq!(
        router.runtime_state.end_orphaned_sub_agents().await,
        0,
        "orphan sweep must not end cross-room children or grandchildren of a closed Room"
    );
    for id in [
        bystander_z.id(),
        child_q.id(),
        grandchild_g.id(),
        working_w.id(),
    ] {
        assert!(
            router.runtime_state.owned.agent_store.get_agent(id).is_ok(),
            "agent {id} must stay alive after closing Room A"
        );
    }
    // The creator edge stays dormant (not cleared) so restoring Room A reconnects it.
    let q_dormant = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .unwrap();
    assert_eq!(q_dormant.parent_agent_id(), Some(parent_p.id()));
    assert_eq!(q_dormant.parent_room_id(), Some(room_a.id()));

    // A NEW card raised by W (another child of closed Room A) while Room A is closed must go
    // straight to the person (without disturbing Q's already-handed-up open card).
    let card_after_id = "card-raised-after-close";
    let _rx_after = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            room_z.id(),
            agent_choice_card(card_after_id, working_w.id()),
        )
        .await
        .expect("creating interaction after Room A closed should succeed");
    assert!(
        !held_cards(&router, room_z.id()).contains(card_after_id),
        "a new card raised while creator Room is closed must be held by the person"
    );
    let inbox = person_inbox_ids(&router, room_z.id()).await;
    assert!(
        inbox.contains(card_before_id),
        "the handed-up card must stay in the person's Inbox"
    );
    assert!(
        inbox.contains(card_after_id),
        "the new card must go directly to the person's Inbox"
    );

    // Updating Q's config must not fail while Room A is closed.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::UpdateAgentConfig(UpdateAgentConfigRequest {
            session_id: room_z.id().to_string(),
            agent_id: child_q.id().to_string(),
            instructions: None,
            max_context_tokens: None,
            clear_max_context_tokens: false,
            execution_mode: None,
            clear_execution_mode: false,
            permission_level: Some(AgentPermissionLevel::Required),
            clear_permission_level: false,
            workspace_id: None,
            clear_workspace_id: false,
            worktree_id: None,
            clear_worktree_id: false,
            reason: None,
            usage_limit: None,
        }),
    )
    .await
    .expect("updating Q's config while creator Room A is closed must succeed");

    // Working child W can finish its turn cleanly without hanging on inactive parent P.
    let working_task = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_task("task-w-live")
        .unwrap()
        .expect("working task must exist");
    assert_eq!(working_task.state, ExecutionState::Working);
    router
        .runtime_state
        .announce_child_finished(
            &working_task,
            None,
            Some(&serde_json::json!({"text": "done"})),
        )
        .await
        .expect("finishing a child turn without an active creator must succeed");

    // 2. Restart kernel with Room A still closed: Q, G, W must survive startup & sweep.
    drop(router);
    let restarted = reboot_after_owner_release(config.clone()).await;
    let restarted_router =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted)), 4);
    assert_eq!(
        restarted_router
            .runtime_state
            .end_orphaned_sub_agents()
            .await,
        0,
        "orphan sweep after restart must keep cross-room agents alive while Room A is closed"
    );
    for id in [
        bystander_z.id(),
        child_q.id(),
        grandchild_g.id(),
        working_w.id(),
    ] {
        assert!(
            restarted_router
                .runtime_state
                .owned
                .agent_store
                .get_agent(id)
                .is_ok(),
            "agent {id} must survive kernel restart while Room A is closed"
        );
    }

    // 3. Bring Room A back via RestoreSession: P returns and Q's dormant edge reconnects.
    dispatch_as_owner(
        &restarted_router,
        LocalDaemonRequest::RestoreSession(RestoreSessionRequest {
            session_id: room_a.id().to_string(),
        }),
    )
    .await
    .expect("restoring Room A must succeed");
    assert!(
        restarted_router
            .runtime_state
            .owned
            .agent_store
            .get_agent(parent_p.id())
            .is_ok(),
        "parent P must return after RestoreSession"
    );
    let q_restored = restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .unwrap();
    assert_eq!(q_restored.parent_agent_id(), Some(parent_p.id()));
    assert_eq!(q_restored.parent_room_id(), Some(room_a.id()));
}

#[tokio::test]
async fn archiving_project_keeps_cross_room_agents_in_other_project_across_restart_and_restore() {
    let home = crate::test_support::TestTempDir::new("cross-room-archive-project");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_p1, parent_p1) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-proj-1", "wt-proj-1"))
        .unwrap();
    let project1_id = room_p1.project_id().to_string();
    let (room_p2, _bystander_p2) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-proj-2", "wt-proj-2"))
        .unwrap();
    assert_ne!(project1_id, room_p2.project_id());

    let child_q2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_p2.id(), "codex")
                .with_alias("child-p2")
                .with_parent(&parent_p1),
        )
        .unwrap();
    let grandchild_g2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_p2.id(), "codex")
                .with_alias("grandchild-p2")
                .with_parent(&child_q2),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    record_working_task(
        &router,
        room_p2.owner_user_id(),
        room_p2.id(),
        child_q2.id(),
        "task-p2-working",
    );

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::ArchiveProject(ArchiveProjectRequest {
            project_id: project1_id.clone(),
        }),
    )
    .await
    .expect("archiving Project 1 must succeed");

    assert_eq!(router.runtime_state.end_orphaned_sub_agents().await, 0);
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q2.id())
        .is_ok());
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(grandchild_g2.id())
        .is_ok());

    drop(router);
    let restarted = reboot_after_owner_release(config.clone()).await;
    let restarted_router =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted)), 4);
    assert_eq!(
        restarted_router
            .runtime_state
            .end_orphaned_sub_agents()
            .await,
        0
    );
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q2.id())
        .is_ok());
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(grandchild_g2.id())
        .is_ok());

    dispatch_as_owner(
        &restarted_router,
        LocalDaemonRequest::RestoreProject(RestoreProjectRequest {
            project_id: project1_id,
        }),
    )
    .await
    .expect("restoring Project 1 must succeed");
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(parent_p1.id())
        .is_ok());
    assert_eq!(
        restarted_router
            .runtime_state
            .owned
            .agent_store
            .get_agent(child_q2.id())
            .unwrap()
            .parent_agent_id(),
        Some(parent_p1.id())
    );
}

#[tokio::test]
async fn archiving_assistant_keeps_other_room_agents_while_deleting_active_assistant_takes_them() {
    let home = crate::test_support::TestTempDir::new("cross-room-assistant-lifecycle");
    let config = test_config_in(&home);
    let app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    let create_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "Assistants": {
            "action": "create",
            "name": "Planner Assistant",
            "provider": "managed-dev-stub",
            "model": "default"
        }
    }))
    .unwrap();
    let assistant = match dispatch_as_owner(&router, create_req).await.unwrap() {
        LocalDaemonResponse::Assistants {
            result: AssistantsResult::Created { assistant },
        } => assistant,
        other => panic!("expected assistant created response, got {other:?}"),
    };
    let asst_room_id = assistant.thread.session_id.clone();
    let asst_agent_id = assistant.thread.agent_id.clone();

    let (room_z, bystander_z, child_q, grandchild_g) = {
        let asst_agent = router
            .runtime_state
            .owned
            .agent_store
            .get_agent(&asst_agent_id)
            .unwrap();
        let mut app = router.app.lock().await;
        let (room_z, bystander_z) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("ws-asst-z", "wt-asst-z"))
            .unwrap();
        let child_q = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(room_z.id(), "codex")
                    .with_alias("asst-child-q")
                    .with_parent(&asst_agent),
            )
            .unwrap();
        let grandchild_g = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(room_z.id(), "codex")
                    .with_alias("asst-grandchild-g")
                    .with_parent(&child_q),
            )
            .unwrap();
        (room_z, bystander_z, child_q, grandchild_g)
    };
    record_working_task(
        &router,
        room_z.owner_user_id(),
        room_z.id(),
        child_q.id(),
        "task-asst-child",
    );

    // 1. Archive/close the assistant's Room -> Q & G stay alive across sweep and restart.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: asst_room_id.clone(),
        }),
    )
    .await
    .expect("closing/archiving assistant Room must succeed");
    assert_eq!(router.runtime_state.end_orphaned_sub_agents().await, 0);
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .is_ok());
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(grandchild_g.id())
        .is_ok());

    drop(router);
    let restarted = reboot_after_owner_release(config.clone()).await;
    let restarted_router =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted)), 4);
    assert_eq!(
        restarted_router
            .runtime_state
            .end_orphaned_sub_agents()
            .await,
        0
    );
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .is_ok());
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(grandchild_g.id())
        .is_ok());

    // 2. Restore the assistant, then delete the now-ACTIVE assistant -> Q & G ARE taken along.
    dispatch_as_owner(
        &restarted_router,
        LocalDaemonRequest::RestoreSession(RestoreSessionRequest {
            session_id: asst_room_id.clone(),
        }),
    )
    .await
    .expect("restoring assistant Room must succeed");

    let delete_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "Assistants": {
            "action": "delete",
            "assistant_id": assistant.assistant_id
        }
    }))
    .unwrap();
    dispatch_as_owner(&restarted_router, delete_req)
        .await
        .expect("deleting active assistant must succeed");

    let _ = restarted_router
        .runtime_state
        .end_orphaned_sub_agents()
        .await;
    assert!(
        restarted_router
            .runtime_state
            .owned
            .agent_store
            .get_agent(child_q.id())
            .is_err(),
        "deleting an active assistant must take its cross-room child along"
    );
    assert!(
        restarted_router
            .runtime_state
            .owned
            .agent_store
            .get_agent(grandchild_g.id())
            .is_err(),
        "deleting an active assistant must take its cross-room grandchild along"
    );
    assert!(
        restarted_router
            .runtime_state
            .owned
            .agent_store
            .get_agent(bystander_z.id())
            .is_ok(),
        "unrelated bystander in Room Z must remain untouched"
    );
}

#[tokio::test]
async fn deleting_already_archived_room_detaches_edge_and_keeps_other_room_agents_while_active_delete_takes_them(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-delete-archived-vs-active");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    // Pair 1: Room A1 archived first, THEN deleted -> child Q1 and grandchild G1 stay alive, Q1 loses only its edge.
    let (room_a1, parent_p1) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "ws-arch-del-a1",
            "wt-arch-del-a1",
        ))
        .unwrap();
    // Pair 2: Room A2 deleted while still active -> child Q2 and grandchild G2 ARE taken along.
    let (room_a2, parent_p2) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-act-del-a2", "wt-act-del-a2"))
        .unwrap();
    let (room_z, bystander_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-del-z", "wt-del-z"))
        .unwrap();

    let child_q1 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "codex")
                .with_alias("child-q1")
                .with_parent(&parent_p1),
        )
        .unwrap();
    let grandchild_g1 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "codex")
                .with_alias("grandchild-g1")
                .with_parent(&child_q1),
        )
        .unwrap();
    let child_q2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "codex")
                .with_alias("child-q2")
                .with_parent(&parent_p2),
        )
        .unwrap();
    let grandchild_g2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "codex")
                .with_alias("grandchild-g2")
                .with_parent(&child_q2),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    // Archive Room A1 first, then delete it.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: room_a1.id().to_string(),
        }),
    )
    .await
    .expect("archiving Room A1 must succeed");
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a1.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting archived Room A1 must succeed");

    // Q1 lost ONLY its creator edge and stays alive with G1.
    assert_eq!(router.runtime_state.end_orphaned_sub_agents().await, 0);
    let q1_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q1.id())
        .expect("Q1 must stay alive when archived Room A1 is deleted");
    assert_eq!(
        q1_after.parent_agent_id(),
        None,
        "Q1 must lose only its creator edge when archived Room A1 is deleted"
    );
    assert_eq!(q1_after.parent_room_id(), None);
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(grandchild_g1.id())
        .is_ok());

    // Now delete ACTIVE Room A2 -> takes Q2 and G2 along.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a2.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting active Room A2 must succeed");
    let _ = router.runtime_state.end_orphaned_sub_agents().await;

    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q2.id())
        .is_err());
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(grandchild_g2.id())
        .is_err());

    // Restart: Q1, G1, bystander stay alive (Q1 still detached); Q2, G2 stay gone.
    drop(router);
    let restarted = reboot_after_owner_release(config.clone()).await;
    let restarted_router =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted)), 4);
    assert_eq!(
        restarted_router
            .runtime_state
            .end_orphaned_sub_agents()
            .await,
        0
    );
    let q1_restarted = restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q1.id())
        .expect("Q1 must survive restart after deleting archived Room A1");
    assert_eq!(q1_restarted.parent_agent_id(), None);
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(grandchild_g1.id())
        .is_ok());
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(bystander_z.id())
        .is_ok());
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q2.id())
        .is_err());
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(grandchild_g2.id())
        .is_err());
}

#[tokio::test]
async fn agent_with_unreachable_creator_on_another_machine_is_never_ended() {
    let home = crate::test_support::TestTempDir::new("cross-room-remote-creator");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_z, local_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-remote-z", "wt-remote-z"))
        .unwrap();
    // Point local_agent's creator edge at a Room/agent that lives on another kernel (absent from
    // this kernel's session_store and with no local `session.deleted` / `agent.deleted` mark).
    let remote_ref: crate::agent::AgentRef = serde_json::from_value(serde_json::json!({
        "agent_id": "agent-remote-creator-on-other-machine",
        "room_id": "session-remote-room-on-other-machine"
    }))
    .unwrap();
    let updated = app
        .agents_mut()
        .set_parent_agent(local_agent.id(), Some(remote_ref))
        .unwrap();
    app.durable_state_store()
        .append_event(
            "agent.updated",
            Some(updated.id().to_string()),
            serde_json::json!({ "agent": updated }),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    assert_eq!(
        router.runtime_state.end_orphaned_sub_agents().await,
        0,
        "an agent whose creator lives on another unreachable machine must never be ended"
    );
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(local_agent.id())
        .is_ok());

    drop(router);
    let restarted = reboot_after_owner_release(config.clone()).await;
    let restarted_router =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted)), 4);
    assert_eq!(
        restarted_router
            .runtime_state
            .end_orphaned_sub_agents()
            .await,
        0,
        "after restart, an agent whose creator is on another machine must still never be ended"
    );
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(local_agent.id())
        .is_ok());
    assert!(restarted_router
        .runtime_state
        .owned
        .session_store
        .get_session(room_z.id())
        .is_ok());
}

#[tokio::test]
async fn failed_session_deleted_store_does_not_mark_or_end_cross_room_agents() {
    let home = crate::test_support::TestTempDir::new("cross-room-failed-delete-store");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-fdel-a", "wt-fdel-a"))
        .unwrap();
    let (room_z, _bystander_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-fdel-z", "wt-fdel-z"))
        .unwrap();
    let child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("fdel-q")
                .with_parent(&parent_p),
        )
        .unwrap();
    let grandchild_g = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("fdel-g")
                .with_parent(&child_q),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    // Simulate a storage failure (e.g., full disk) right when writing `session.deleted`.
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute_batch(&format!(
            "CREATE TRIGGER fail_session_deleted_once
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'session.deleted' AND NEW.subject_id = '{}'
             BEGIN
                 SELECT RAISE(ABORT, 'simulated disk full writing session.deleted');
             END;",
            room_a.id()
        ))
        .unwrap();
    }

    let err = dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect_err("deleting Room A must fail when storing session.deleted fails");
    assert!(
        err.to_string().contains("simulated disk full"),
        "expected simulated failure error, got {err:?}"
    );

    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute_batch("DROP TRIGGER fail_session_deleted_once;")
            .unwrap();
    }

    // Running the cleanup pass must end 0 agents: Room A was never deleted, so Q and G must stay.
    assert_eq!(
        router.runtime_state.end_orphaned_sub_agents().await,
        0,
        "cleanup pass must not end cross-room agents when session.deleted failed to store"
    );
    for id in [parent_p.id(), child_q.id(), grandchild_g.id()] {
        assert!(
            router.runtime_state.owned.agent_store.get_agent(id).is_ok(),
            "agent {id} must stay alive after failed session.deleted store"
        );
    }

    // Restart too: still 0 agents ended and Room A, P, Q, G all survive.
    drop(router);
    let restarted = reboot_after_owner_release(config.clone()).await;
    let restarted_router =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted)), 4);
    assert_eq!(
        restarted_router
            .runtime_state
            .end_orphaned_sub_agents()
            .await,
        0
    );
    for id in [parent_p.id(), child_q.id(), grandchild_g.id()] {
        assert!(restarted_router
            .runtime_state
            .owned
            .agent_store
            .get_agent(id)
            .is_ok());
    }
}

#[tokio::test]
async fn failed_created_peer_release_and_detach_block_archived_room_deletion_and_retry_cleanly() {
    let home = crate::test_support::TestTempDir::new("cross-room-failed-release-retry");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-frel-a", "wt-frel-a"))
        .unwrap();
    let (room_z, _bystander_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-frel-z", "wt-frel-z"))
        .unwrap();
    let child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("frel-q")
                .with_parent(&parent_p),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let peer_link = crate::durable_state::agent_lifecycle::created_peers::CreatedPeer {
        creator_room: room_a.id().to_string(),
        creator_agent: parent_p.id().to_string(),
        kernel: "kernel-remote-peer".to_string(),
        peer: "agent-remote-peer".to_string(),
        created_at_ms: 0,
    };
    router
        .runtime_state
        .record_created_peer(peer_link.clone())
        .expect("recording created_peer link must succeed");

    // Archive Room A first.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: room_a.id().to_string(),
        }),
    )
    .await
    .unwrap();

    // 1. Simulate a durable store failure when writing `agent.updated` during detach:
    //    delete must fail AND in-memory parent_agent_id must remain intact (not cleared ahead of
    //    storage).
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute_batch(&format!(
            "CREATE TRIGGER fail_detach_agent_updated
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'agent.updated' AND NEW.subject_id = '{}'
             BEGIN
                 SELECT RAISE(ABORT, 'simulated failure persisting agent detach');
             END;",
            child_q.id()
        ))
        .unwrap();
    }
    let detach_err = dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect_err("deleting archived Room A must fail when durable detach fails");
    assert!(
        detach_err.to_string().contains("simulated failure"),
        "expected detach error, got {detach_err:?}"
    );
    assert_eq!(
        router
            .runtime_state
            .owned
            .agent_store
            .get_agent(child_q.id())
            .unwrap()
            .parent_agent_id(),
        Some(parent_p.id()),
        "in-memory creator edge must stay intact when durable detach fails"
    );
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute_batch("DROP TRIGGER fail_detach_agent_updated;")
            .unwrap();
    }

    // 2. Simulate a failure releasing the cross-kernel `created_peers` link:
    //    delete must return an error, NOT write `session.deleted`, and leave the remote peer alive
    //    (`created_peer_creator_ended == false`).
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_release_created_peer
             BEFORE DELETE ON created_peers
             BEGIN
                 SELECT RAISE(ABORT, 'simulated failure releasing created_peer');
             END;",
        )
        .unwrap();
    }
    let release_err = dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect_err("deleting archived Room A must fail when releasing created_peers fails");
    assert!(
        release_err.to_string().contains("simulated failure"),
        "expected created_peer release error, got {release_err:?}"
    );
    assert!(
        !router.runtime_state.created_peer_creator_ended(&peer_link),
        "remote peer must NOT be marked ended when release failed and delete was refused"
    );
    assert!(
        router
            .runtime_state
            .owned
            .session_store
            .get_session(room_a.id())
            .is_ok(),
        "Room A must remain present so deletion can be retried"
    );

    // 3. Remove the fault and retry: deletion now succeeds, link is released, Q stays detached.
    {
        let conn = rusqlite::Connection::open(config.durable_state_path()).unwrap();
        conn.execute_batch("DROP TRIGGER fail_release_created_peer;")
            .unwrap();
    }
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("retrying archived Room A deletion must succeed once storage recovers");
    assert!(
        router
            .runtime_state
            .owned
            .durable_state_store
            .created_peers()
            .unwrap()
            .iter()
            .all(|link| link.creator_room != room_a.id()),
        "created_peers link must be released on successful retry"
    );
    let q_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .expect("Q must remain alive after archived Room A deletion");
    assert_eq!(q_after.parent_agent_id(), None);
}

#[tokio::test]
async fn folder_check_against_closed_parent_room_still_enforced_and_consistent_after_restore() {
    let home = crate::test_support::TestTempDir::new("cross-room-closed-parent-folder");
    let parent_dir = home.join("parent-root");
    let child_dir_initial = parent_dir.join("child-initial");
    let child_dir_inside = parent_dir.join("child-inside");
    let outside_dir = home.join("outside-parent");
    for dir in [
        &parent_dir,
        &child_dir_initial,
        &child_dir_inside,
        &outside_dir,
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            parent_dir.to_string_lossy(),
            parent_dir.to_string_lossy(),
        ))
        .unwrap();
    let (room_z, _bystander_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            child_dir_initial.to_string_lossy(),
            child_dir_initial.to_string_lossy(),
        ))
        .unwrap();
    let child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("folder-child-q")
                .with_parent(&parent_p),
        )
        .unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    // Close/archive parent's Room A.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: room_a.id().to_string(),
        }),
    )
    .await
    .unwrap();

    // Changing child Q's folder OUTSIDE parent's folder MUST be refused even while Room A is closed.
    let outside_err = dispatch_as_owner(
        &router,
        LocalDaemonRequest::UpdateAgentConfig(UpdateAgentConfigRequest {
            session_id: room_z.id().to_string(),
            agent_id: child_q.id().to_string(),
            instructions: None,
            max_context_tokens: None,
            clear_max_context_tokens: false,
            execution_mode: None,
            clear_execution_mode: false,
            permission_level: None,
            clear_permission_level: false,
            workspace_id: Some(outside_dir.to_string_lossy().into_owned()),
            clear_workspace_id: false,
            worktree_id: Some(outside_dir.to_string_lossy().into_owned()),
            clear_worktree_id: false,
            reason: None,
            usage_limit: None,
        }),
    )
    .await
    .expect_err("moving child Q outside its closed parent's folder must be refused");
    assert!(
        !outside_err.to_string().is_empty(),
        "refusal error must explain the directory restriction"
    );

    // Changing child Q's folder to another subfolder INSIDE parent's folder MUST succeed.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::UpdateAgentConfig(UpdateAgentConfigRequest {
            session_id: room_z.id().to_string(),
            agent_id: child_q.id().to_string(),
            instructions: None,
            max_context_tokens: None,
            clear_max_context_tokens: false,
            execution_mode: None,
            clear_execution_mode: false,
            permission_level: None,
            clear_permission_level: false,
            workspace_id: Some(child_dir_inside.to_string_lossy().into_owned()),
            clear_workspace_id: false,
            worktree_id: Some(child_dir_inside.to_string_lossy().into_owned()),
            clear_worktree_id: false,
            reason: None,
            usage_limit: None,
        }),
    )
    .await
    .expect("moving child Q to a subfolder inside its closed parent's folder must succeed");

    // Restore parent's Room A: child and parent still fit, and configuring either remains valid.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::RestoreSession(RestoreSessionRequest {
            session_id: room_a.id().to_string(),
        }),
    )
    .await
    .unwrap();
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::UpdateAgentConfig(UpdateAgentConfigRequest {
            session_id: room_z.id().to_string(),
            agent_id: child_q.id().to_string(),
            instructions: None,
            max_context_tokens: None,
            clear_max_context_tokens: false,
            execution_mode: None,
            clear_execution_mode: false,
            permission_level: Some(AgentPermissionLevel::Required),
            clear_permission_level: false,
            workspace_id: None,
            clear_workspace_id: false,
            worktree_id: None,
            clear_worktree_id: false,
            reason: None,
            usage_limit: None,
        }),
    )
    .await
    .expect("child Q must remain consistent with restored parent P");
}

#[tokio::test]
async fn reparented_cross_room_agent_during_deletion_survives_next_sweep() {
    let home = crate::test_support::TestTempDir::new("cross-room-reparent-sweep");
    let wt = home.join("wt-reparent-sweep");
    std::fs::create_dir_all(&wt).unwrap();
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt.to_string_lossy(),
            wt.to_string_lossy(),
        ))
        .unwrap();
    let (room_z, new_parent_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt.to_string_lossy(),
            wt.to_string_lossy(),
        ))
        .unwrap();
    let child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("reparent-sweep-q")
                .with_parent(&parent_p),
        )
        .unwrap();
    let grandchild_g = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("reparent-sweep-g")
                .with_parent(&child_q),
        )
        .unwrap();
    let unmoved_u = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("reparent-sweep-unmoved")
                .with_parent(&parent_p),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    // Record the exact durable state present mid-deletion of active Room A: `session.deleted` and
    // the `agent.subtree_deleting` mark naming Q, G, and U have been written while Q is still in
    // Room Z and not fenced for deletion.
    let durable_room_a = router
        .runtime_state
        .owned
        .session_end_snapshot(room_a.id())
        .unwrap();
    router
        .runtime_state
        .owned
        .durable_state_store
        .append_event(
            "session.deleted",
            Some(room_a.id().to_string()),
            serde_json::json!({ "session": durable_room_a }),
        )
        .unwrap();
    router
        .runtime_state
        .owned
        .durable_state_store
        .append_event(
            crate::durable_state::agent_subtree_deletion::AGENT_SUBTREE_DELETING,
            Some(child_q.id().to_string()),
            serde_json::json!({
                "deleted_parent_room_id": room_a.id(),
                "deleted_room_agent_ids": [parent_p.id()],
                "agent_ids": [child_q.id(), grandchild_g.id(), unmoved_u.id()],
            }),
        )
        .unwrap();

    // Give Q a new live parent in Room Z while Room A's deletion is in flight.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::SetAgentParent(SetAgentParentRequest {
            session_id: room_z.id().to_string(),
            agent_id: child_q.id().to_string(),
            parent_agent_id: Some(new_parent_z.id().to_string()),
        }),
    )
    .await
    .expect("re-parenting Q to living parent in Room Z must succeed");

    // Next orphan cleanup sweep runs: unmoved U MUST end, while re-parented Q & G MUST stay alive
    // and their stale deletion marks MUST be cleared.
    let ended = router.runtime_state.end_orphaned_sub_agents().await;
    assert_eq!(
        ended, 1,
        "only the unmoved cross-room child U should be ended"
    );
    assert!(
        router
            .runtime_state
            .owned
            .agent_store
            .get_agent(unmoved_u.id())
            .is_err(),
        "unmoved child U must be ended by the sweep"
    );
    let q_live = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .expect("re-parented child Q must survive the next sweep");
    assert_eq!(q_live.parent_agent_id(), Some(new_parent_z.id()));
    assert!(
        router
            .runtime_state
            .owned
            .agent_store
            .get_agent(grandchild_g.id())
            .is_ok(),
        "grandchild G below re-parented Q must survive the next sweep"
    );
    assert!(
        !router
            .runtime_state
            .owned
            .durable_state_store
            .agents_marked_deleting()
            .unwrap()
            .iter()
            .any(|id| id == child_q.id() || id == grandchild_g.id()),
        "stale deletion marks for re-parented Q and G must be removed"
    );
    assert!(
        !router
            .runtime_state
            .owned
            .durable_state_store
            .agent_deletion_recorded(child_q.id())
            .unwrap(),
        "spared re-parented Q must not remain cached as deleted"
    );
}

#[tokio::test]
async fn reparented_cross_room_agent_during_deletion_survives_kernel_restart() {
    let home = crate::test_support::TestTempDir::new("cross-room-reparent-restart");
    let wt = home.join("wt-reparent-restart");
    std::fs::create_dir_all(&wt).unwrap();
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt.to_string_lossy(),
            wt.to_string_lossy(),
        ))
        .unwrap();
    let (room_z, new_parent_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt.to_string_lossy(),
            wt.to_string_lossy(),
        ))
        .unwrap();
    let child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("reparent-restart-q")
                .with_parent(&parent_p),
        )
        .unwrap();
    let grandchild_g = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("reparent-restart-g")
                .with_parent(&child_q),
        )
        .unwrap();
    let unmoved_u = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("reparent-restart-unmoved")
                .with_parent(&parent_p),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    // Record mid-deletion state for Room A, re-parent Q to living parent in Room Z, then crash /
    // restart the kernel before teardown runs.
    let durable_room_a = router
        .runtime_state
        .owned
        .session_end_snapshot(room_a.id())
        .unwrap();
    router
        .runtime_state
        .owned
        .durable_state_store
        .append_event(
            "session.deleted",
            Some(room_a.id().to_string()),
            serde_json::json!({ "session": durable_room_a }),
        )
        .unwrap();
    router
        .runtime_state
        .owned
        .durable_state_store
        .append_event(
            crate::durable_state::agent_subtree_deletion::AGENT_SUBTREE_DELETING,
            Some(child_q.id().to_string()),
            serde_json::json!({
                "deleted_parent_room_id": room_a.id(),
                "deleted_room_agent_ids": [parent_p.id()],
                "agent_ids": [child_q.id(), grandchild_g.id(), unmoved_u.id()],
            }),
        )
        .unwrap();

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::SetAgentParent(SetAgentParentRequest {
            session_id: room_z.id().to_string(),
            agent_id: child_q.id().to_string(),
            parent_agent_id: Some(new_parent_z.id().to_string()),
        }),
    )
    .await
    .expect("re-parenting Q before restart must succeed");

    drop(router);
    let restarted = reboot_after_owner_release(config.clone()).await;
    let restarted_router =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted)), 4);

    // Startup recovery pass runs: unmoved U ends, while re-parented Q & G survive and lose their
    // stale marks.
    let ended = restarted_router
        .runtime_state
        .end_orphaned_sub_agents()
        .await;
    assert_eq!(
        ended, 1,
        "only the unmoved cross-room child U should be ended on kernel start"
    );
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(unmoved_u.id())
        .is_err());
    let q_restarted = restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .expect("re-parented child Q must survive kernel restart");
    assert_eq!(q_restarted.parent_agent_id(), Some(new_parent_z.id()));
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(grandchild_g.id())
        .is_ok());
    assert!(
        !restarted_router
            .runtime_state
            .owned
            .durable_state_store
            .agents_marked_deleting()
            .unwrap()
            .iter()
            .any(|id| id == child_q.id() || id == grandchild_g.id()),
        "stale deletion marks for re-parented Q and G must be removed on kernel start"
    );
    assert!(
        !restarted_router
            .runtime_state
            .owned
            .durable_state_store
            .agent_deletion_recorded(child_q.id())
            .unwrap(),
        "spared re-parented Q must not be reported as deleted after restart"
    );
}

#[tokio::test]
async fn detach_ended_room_preserves_concurrently_reparented_second_child() {
    let home = crate::test_support::TestTempDir::new("cross-room-detach-reparent-race");
    let wt = home.join("wt-detach-race");
    std::fs::create_dir_all(&wt).unwrap();
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt.to_string_lossy(),
            wt.to_string_lossy(),
        ))
        .unwrap();
    let (room_z, new_parent_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt.to_string_lossy(),
            wt.to_string_lossy(),
        ))
        .unwrap();
    let child_q1 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("detach-race-q1")
                .with_parent(&parent_p),
        )
        .unwrap();
    let child_q2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("detach-race-q2")
                .with_parent(&parent_p),
        )
        .unwrap();
    let grandchild_g1 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("detach-race-g1")
                .with_parent(&child_q1),
        )
        .unwrap();
    let grandchild_g2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("detach-race-g2")
                .with_parent(&child_q2),
        )
        .unwrap();
    let owner_user_id = room_z.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    // Give parent_p Yolo and explicitly set Q1/Q2 to Required before raising G1/G2's permission
    // cards (otherwise Q1/Q2 would inherit Yolo from parent_p), so parent_p holds both cards.
    // Then raise Q1/Q2 to Yolo (parent_p keeps holding both cards until detached), and launch
    // Q1/Q2's `dev-stub` provider runs AFTER changing their permissions (otherwise
    // `limit_local_runs` retires the pre-change runs). When detach clears the first child's
    // parent, `recheck_subtree_decisions` moves that child's grandchild card from parent_p to
    // the child (`announce = true`) -> `deliver_agent_inbox` ->
    // `provider_runtime_lanes.acquire(run_first.id()).await`, which blocks deterministically on
    // our held lane permit before the loop reaches the second child.
    set_agent_yolo(&router, room_a.id(), parent_p.id()).await;
    for child_id in [child_q1.id(), child_q2.id()] {
        dispatch_as_owner(
            &router,
            LocalDaemonRequest::UpdateAgentConfig(UpdateAgentConfigRequest {
                session_id: room_z.id().to_string(),
                agent_id: child_id.to_string(),
                instructions: None,
                max_context_tokens: None,
                clear_max_context_tokens: false,
                execution_mode: None,
                clear_execution_mode: false,
                permission_level: Some(AgentPermissionLevel::Required),
                clear_permission_level: false,
                workspace_id: None,
                clear_workspace_id: false,
                worktree_id: None,
                clear_worktree_id: false,
                reason: None,
                usage_limit: None,
            }),
        )
        .await
        .expect("setting child to Required before raising cards must succeed");
    }
    {
        let mut locked_app = router.app.lock().await;
        let _ = launch_test_provider(
            &mut locked_app,
            room_a.id(),
            parent_p.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        for agent_id in [grandchild_g1.id(), grandchild_g2.id()] {
            let _ = launch_test_provider(
                &mut locked_app,
                room_z.id(),
                agent_id,
                "dev-stub",
                "dev-stub",
                "room-model",
            );
        }
    }
    let _rx1 = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            room_z.id(),
            agent_choice_card("card-detach-race-g1", grandchild_g1.id()),
        )
        .await
        .expect("creating interaction for g1 should succeed");
    let _rx2 = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            room_z.id(),
            agent_choice_card("card-detach-race-g2", grandchild_g2.id()),
        )
        .await
        .expect("creating interaction for g2 should succeed");
    set_agent_yolo(&router, room_z.id(), child_q1.id()).await;
    set_agent_yolo(&router, room_z.id(), child_q2.id()).await;
    let (run_q1, run_q2) = {
        let mut locked_app = router.app.lock().await;
        let _ = launch_test_provider(
            &mut locked_app,
            room_z.id(),
            new_parent_z.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let run_q1 = launch_test_provider(
            &mut locked_app,
            room_z.id(),
            child_q1.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let run_q2 = launch_test_provider(
            &mut locked_app,
            room_z.id(),
            child_q2.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        (run_q1, run_q2)
    };
    assert!(
        router
            .runtime_state
            .owned
            .provider_store
            .get_run_for_agent(room_z.id(), child_q1.id())
            .is_some()
            && router
                .runtime_state
                .owned
                .provider_store
                .get_run_for_agent(room_z.id(), child_q2.id())
                .is_some(),
        "both Q1 and Q2 must have live provider runs before detaching"
    );
    let held = held_cards(&router, room_z.id());
    assert!(
        held.contains("card-detach-race-g1") && held.contains("card-detach-race-g2"),
        "parent_p must hold both g1 and g2 cards right before detach starts"
    );

    // Mark Q1 and Q2 as having active running prompts so urgent `child_decision` delivery takes
    // the steer path and awaits `provider_runtime_lanes.acquire(run.id())`.
    let room_z_snap = router
        .runtime_state
        .owned
        .session_store
        .get_session(room_z.id())
        .unwrap();
    router
        .runtime_state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(
            &room_z_snap,
            crate::session::PromptQueueItem::new(
                "prompt-detach-race-q1",
                "att-detach-race-q1",
                child_q1.id(),
                "working",
                crate::session::PromptStatus::Running,
            ),
            false,
        )
        .unwrap();
    router
        .runtime_state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(
            &room_z_snap,
            crate::session::PromptQueueItem::new(
                "prompt-detach-race-q2",
                "att-detach-race-q2",
                child_q2.id(),
                "working",
                crate::session::PromptStatus::Running,
            ),
            false,
        )
        .unwrap();
    assert!(
        router
            .runtime_state
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&room_z_snap, child_q1.id())
            .is_some()
            && router
                .runtime_state
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&room_z_snap, child_q2.id())
                .is_some(),
        "both Q1 and Q2 must show active prompts before detaching"
    );

    let retired_agents = router
        .runtime_state
        .owned
        .session_store
        .get_session(room_a.id())
        .unwrap()
        .agents()
        .to_vec();

    let lanes = router.runtime_state.provider_runtime_lanes_for_test();
    let permit_q1 = lanes.acquire(run_q1.id()).await;
    let permit_q2 = lanes.acquire(run_q2.id()).await;

    let mut events = router
        .runtime_state
        .owned
        .durable_state_store
        .subscribe_appended_events();
    let state = router.runtime_state.clone();
    let room_a_id = room_a.id().to_string();
    let detach_task = tokio::spawn(async move {
        state
            .detach_cross_room_children_of_ended_room(&room_a_id, &retired_agents)
            .await
    });

    // Wait for the first child's `agent.updated` event AND its urgent `child_decision` inbox
    // occurrence, proving the loop is now paused on `lanes.acquire(run_first)` before touching the
    // second child.
    let first_id = loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("first child's detach event must arrive promptly")
            .expect("event stream must stay open");
        if ev.kind == "agent.updated" {
            if let Some(subj) = ev.subject_id.as_deref() {
                if subj == child_q1.id() || subj == child_q2.id() {
                    break subj.to_string();
                }
            }
        }
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if router
            .runtime_state
            .owned
            .durable_state_store
            .agent_urgent_delivery_front(room_z.id(), &first_id)
            .unwrap()
            .is_some()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "first child must enter urgent child_decision delivery and block on its lane permit"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        !detach_task.is_finished(),
        "detach_task must still be paused inside the first child's await"
    );

    let (second_id, permit_first, permit_second) = if first_id == child_q1.id() {
        (child_q2.id().to_string(), permit_q1, permit_q2)
    } else {
        (child_q1.id().to_string(), permit_q2, permit_q1)
    };
    // Release the second child's lane before re-parenting it, while keeping the first child's lane
    // held so `detach_task` stays deterministically frozen on the first child's `.await`.
    drop(permit_second);

    // Re-parent the second child to live `new_parent_z` (Required, so G2's card moves cleanly to
    // User without awaiting Q2's lane) while `detach_task` is still paused on the first child.
    router
        .runtime_state
        .set_agent_parent(
            &owner_user_id,
            None,
            SetAgentParentRequest {
                session_id: room_z.id().to_string(),
                agent_id: second_id.clone(),
                parent_agent_id: Some(new_parent_z.id().to_string()),
            },
        )
        .await
        .expect("re-parenting second child during first child's await must succeed");
    assert!(
        !detach_task.is_finished(),
        "detach_task must still be paused on the first child's lane after re-parenting the second child"
    );

    // Release the first child's lane permit so `detach_cross_room_children_of_ended_room` finishes
    // the loop.
    drop(permit_first);
    detach_task
        .await
        .expect("detach task must not panic")
        .expect("detach_cross_room_children_of_ended_room must succeed");

    let second_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(&second_id)
        .expect("second child must stay alive");
    assert_eq!(
        second_after.parent_agent_id(),
        Some(new_parent_z.id()),
        "detach loop must not wipe a brand-new live parent set during an earlier child's await"
    );
}

#[tokio::test]
async fn grandchild_marked_deleting_still_ends_when_intermediate_parent_already_deleted() {
    let home = crate::test_support::TestTempDir::new("cross-room-grandchild-parent-gone");
    let wt = home.join("wt-gc-gone");
    std::fs::create_dir_all(&wt).unwrap();
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt.to_string_lossy(),
            wt.to_string_lossy(),
        ))
        .unwrap();
    let (room_z, _bystander_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt.to_string_lossy(),
            wt.to_string_lossy(),
        ))
        .unwrap();
    let child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("gc-gone-q")
                .with_parent(&parent_p),
        )
        .unwrap();
    let grandchild_g = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("gc-gone-g")
                .with_parent(&child_q),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    // Record active Room A deletion + `agent.subtree_deleting` naming `[Q, G]`.
    let durable_room_a = router
        .runtime_state
        .owned
        .session_end_snapshot(room_a.id())
        .unwrap();
    router
        .runtime_state
        .owned
        .durable_state_store
        .append_event(
            "session.deleted",
            Some(room_a.id().to_string()),
            serde_json::json!({ "session": durable_room_a }),
        )
        .unwrap();
    let mark_event = router
        .runtime_state
        .owned
        .durable_state_store
        .append_event(
            crate::durable_state::agent_subtree_deletion::AGENT_SUBTREE_DELETING,
            Some(child_q.id().to_string()),
            serde_json::json!({
                "deleted_parent_room_id": room_a.id(),
                "deleted_room_agent_ids": [parent_p.id()],
                "agent_ids": [child_q.id(), grandchild_g.id()],
            }),
        )
        .unwrap();

    // Simulate Q already having been destroyed (`agent.deleted` persisted & Q gone from
    // `agent_store`), while grandchild G is still alive in `agent_store` (e.g., transient failure
    // or crash between destroying Q and destroying G).
    router
        .runtime_state
        .owned
        .durable_state_store
        .append_event(
            "agent.deleted",
            Some(child_q.id().to_string()),
            serde_json::json!({ "agent": child_q }),
        )
        .unwrap();
    router
        .runtime_state
        .owned
        .agent_store
        .destroy_agent(
            child_q.id(),
            &mut router.runtime_state.owned.session_store.write(),
        )
        .expect("child Q should be removed from agent_store");

    // Now the deletion teardown processes G: it MUST end G immediately instead of stripping G's
    // mark and leaving G alive.
    let room_agents = std::collections::HashSet::from([parent_p.id().to_string()]);
    router
        .runtime_state
        .destroy_cross_room_agents_for_deleted_room(
            room_a.id(),
            &room_agents,
            i64::try_from(mark_event.sequence).ok(),
            std::slice::from_ref(&grandchild_g),
        )
        .await;
    assert!(
        router
            .runtime_state
            .owned
            .agent_store
            .get_agent(grandchild_g.id())
            .is_err(),
        "grandchild G must be ended immediately when its intermediate parent Q is already deleted"
    );
}
