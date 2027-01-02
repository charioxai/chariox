// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Cross-room agent lifecycle: ending, closing, archiving, or deleting any agent, Assistant, Room,
//! or Project ends only what lives in the same Room. Agents started in other Rooms stay alive,
//! keep their name, settings, rights, and history, and belong to the person (`None`) once their
//! creator or creator Room is deleted — staying visible in their own Room and surviving even if
//! another agent in their own Room is deleted afterwards.

use super::*;
use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
use crate::local::{
    ArchiveProjectRequest, AssistantsResult, DeleteProjectRequest, DeleteSessionRequest,
    DestroyAgentRequest, EndSessionRequest, RestoreProjectRequest, RestoreSessionRequest,
    SetAgentParentRequest, UpdateAgentConfigRequest,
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
async fn archiving_and_deleting_active_assistant_keeps_other_room_agents_and_reparents_to_room_leader(
) {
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

    // 2. Restore the assistant, then delete the now-ACTIVE assistant -> Q & G STAY ALIVE and Q
    //    belongs to the person (`None`), staying visible in Room Z.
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

    assert_eq!(
        restarted_router
            .runtime_state
            .end_orphaned_sub_agents()
            .await,
        0
    );
    let q_after = restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .expect("deleting an active assistant must keep its cross-room child alive");
    assert_eq!(
        q_after.parent_agent_id(),
        None,
        "surviving cross-room child must belong to the person (None), never another agent"
    );
    assert!(q_after.is_room_agent());
    assert_eq!(q_after.parent_room_id(), None);
    assert_eq!(q_after.alias(), Some("asst-child-q"));
    let g_after = restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(grandchild_g.id())
        .expect("deleting an active assistant must keep its cross-room grandchild alive");
    assert_eq!(g_after.parent_agent_id(), Some(child_q.id()));
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(bystander_z.id())
        .is_ok());

    // Restart once more: Q & G still alive and Q's detached person-owned state persists.
    drop(restarted_router);
    let rebooted = reboot_after_owner_release(config.clone()).await;
    let rebooted_router =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(rebooted)), 4);
    assert_eq!(
        rebooted_router
            .runtime_state
            .end_orphaned_sub_agents()
            .await,
        0
    );
    let q_rebooted = rebooted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .expect("Q must survive restart after active assistant deletion");
    assert_eq!(q_rebooted.parent_agent_id(), None);
    assert!(q_rebooted.is_room_agent());
    assert_eq!(q_rebooted.parent_room_id(), None);
    assert!(rebooted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(grandchild_g.id())
        .is_ok());
}

#[tokio::test]
async fn deleting_active_or_closed_room_and_project_keeps_other_room_agents_with_real_new_parent() {
    let home = crate::test_support::TestTempDir::new("cross-room-delete-keeps-all");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    // Pair 1: Room A1 archived first, THEN deleted -> Q1 and G1 stay alive, Q1 gets leader_z.
    let (room_a1, parent_p1) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "ws-arch-del-a1",
            "wt-arch-del-a1",
        ))
        .unwrap();
    // Pair 2: Room A2 deleted while ACTIVE (with working Q2 + custom settings) -> Q2 and G2 stay alive.
    let (room_a2, parent_p2) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-act-del-a2", "wt-act-del-a2"))
        .unwrap();
    // Pair 3: Project P3 containing active Room A3 deleted via DeleteProject -> Q3 and G3 stay alive.
    let (room_a3, parent_p3) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "ws-proj-del-a3",
            "wt-proj-del-a3",
        ))
        .unwrap();
    let project_a3_id = room_a3.project_id().to_string();
    let (room_z, leader_z) = crate::app::KernelSessionService::new(&mut app)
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
    let child_q3 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "codex")
                .with_alias("child-q3")
                .with_parent(&parent_p3),
        )
        .unwrap();
    let grandchild_g3 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "codex")
                .with_alias("grandchild-g3")
                .with_parent(&child_q3),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    // Give Q2 custom execution mode & active working state to prove settings + work survive.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::UpdateAgentConfig(UpdateAgentConfigRequest {
            session_id: room_z.id().to_string(),
            agent_id: child_q2.id().to_string(),
            instructions: None,
            max_context_tokens: None,
            clear_max_context_tokens: false,
            execution_mode: Some(crate::provider::AgentExecutionMode::Plan),
            clear_execution_mode: false,
            permission_level: None,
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
    .unwrap();
    record_working_task(
        &router,
        room_z.owner_user_id(),
        room_z.id(),
        child_q2.id(),
        "task-q2-working",
    );
    router
        .runtime_state
        .owned
        .operational_history_store
        .append_transcript(
            &crate::history::SessionHistoryEntry::user_prompt(
                room_z.id(),
                "att-q2",
                child_q2.id(),
                "q2-history-phrase-stays-intact",
            ),
            crate::history::HistoryEventTurnContext::default(),
        )
        .unwrap();

    // 1. Archive Room A1, then delete it.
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

    // 2. Delete ACTIVE Room A2.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a2.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting active Room A2 must succeed");

    // 3. Delete Project P3 (containing active Room A3).
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteProject(DeleteProjectRequest {
            project_id: project_a3_id,
        }),
    )
    .await
    .expect("deleting Project P3 must succeed");

    // All three Rooms and their own agents ended; ALL cross-room children & grandchildren stay
    // alive and belong to the person (`None`), staying visible in Room Z.
    assert_eq!(router.runtime_state.end_orphaned_sub_agents().await, 0);
    for gone_parent in [parent_p1.id(), parent_p2.id(), parent_p3.id()] {
        assert!(router
            .runtime_state
            .owned
            .agent_store
            .get_agent(gone_parent)
            .is_err());
    }
    for (child, grandchild, expected_alias) in [
        (&child_q1, &grandchild_g1, "child-q1"),
        (&child_q2, &grandchild_g2, "child-q2"),
        (&child_q3, &grandchild_g3, "child-q3"),
    ] {
        let c = router
            .runtime_state
            .owned
            .agent_store
            .get_agent(child.id())
            .expect("cross-room child must stay alive when creator Room/Project is deleted");
        assert_eq!(
            c.parent_agent_id(),
            None,
            "cross-room child {expected_alias} must belong to the person (None)"
        );
        assert!(c.is_room_agent());
        assert_eq!(c.parent_room_id(), None);
        assert_eq!(c.alias(), Some(expected_alias));
        let g = router
            .runtime_state
            .owned
            .agent_store
            .get_agent(grandchild.id())
            .expect("cross-room grandchild must stay alive");
        assert_eq!(g.parent_agent_id(), Some(child.id()));
    }
    let q2_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q2.id())
        .unwrap();
    assert_eq!(
        q2_after.execution_mode_override(),
        Some(crate::provider::AgentExecutionMode::Plan),
        "surviving cross-room child must keep its settings"
    );
    let q2_tasks = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_tasks(Some(room_z.id()), Some(child_q2.id()))
        .unwrap();
    assert!(
        q2_tasks
            .iter()
            .any(|t| t.task_id == "task-q2-working" && t.state == ExecutionState::Working),
        "working cross-room child must stay Working"
    );
    let q2_hist = router
        .runtime_state
        .owned
        .operational_history_store
        .load_session_history_entries(room_z.id(), Some(child_q2.id()))
        .unwrap();
    assert!(
        q2_hist
            .iter()
            .any(|entry| entry.text.contains("q2-history-phrase-stays-intact")),
        "surviving cross-room child must keep its history"
    );

    // Restart: all survive with their real new parent persisted.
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
    for (child, grandchild) in [
        (&child_q1, &grandchild_g1),
        (&child_q2, &grandchild_g2),
        (&child_q3, &grandchild_g3),
    ] {
        let c = restarted_router
            .runtime_state
            .owned
            .agent_store
            .get_agent(child.id())
            .expect("surviving cross-room child must persist across restart");
        assert_eq!(c.parent_agent_id(), None);
        assert!(c.is_room_agent());
        assert_eq!(c.parent_room_id(), None);
        assert!(restarted_router
            .runtime_state
            .owned
            .agent_store
            .get_agent(grandchild.id())
            .is_ok());
    }
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(leader_z.id())
        .is_ok());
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
    let (room_z, leader_z) = crate::app::KernelSessionService::new(&mut app)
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
    assert!(q_after.is_room_agent());
    let _ = leader_z;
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
async fn reparent_deleted_room_preserves_concurrently_reparented_second_child() {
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
    let (room_z, leader_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt.to_string_lossy(),
            wt.to_string_lossy(),
        ))
        .unwrap();
    let explicit_parent_z = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(room_z.id(), "dev-stub").with_alias("explicit-z"))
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
    set_agent_yolo(&router, room_z.id(), leader_z.id()).await;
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
            leader_z.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _ = launch_test_provider(
            &mut locked_app,
            room_z.id(),
            explicit_parent_z.id(),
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
    let retired_agent_ids: Vec<String> = retired_agents
        .iter()
        .map(|agent| agent.id().to_string())
        .collect();
    let detach_task = tokio::spawn(async move {
        state
            .detach_cross_room_children_of_deleted_room(&room_a_id, &retired_agent_ids)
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

    // Re-parent the second child to live `explicit_parent_z` (Required, distinct from `leader_z`,
    // so G2's card moves cleanly to User without awaiting Q2's lane) while `detach_task` is still
    // paused on the first child.
    router
        .runtime_state
        .set_agent_parent(
            &owner_user_id,
            None,
            SetAgentParentRequest {
                session_id: room_z.id().to_string(),
                agent_id: second_id.clone(),
                parent_agent_id: Some(explicit_parent_z.id().to_string()),
            },
        )
        .await
        .expect("re-parenting second child during first child's await must succeed");
    assert!(
        !detach_task.is_finished(),
        "detach_task must still be paused on the first child's lane after re-parenting the second child"
    );

    // Release the first child's lane permit so `detach_cross_room_children_of_deleted_room`
    // finishes the loop.
    drop(permit_first);
    detach_task
        .await
        .expect("detach task must not panic")
        .expect("detach_cross_room_children_of_deleted_room must succeed");

    let second_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(&second_id)
        .expect("second child must stay alive");
    assert_eq!(
        second_after.parent_agent_id(),
        Some(explicit_parent_z.id()),
        "reparent loop must not overwrite a brand-new live parent set during an earlier child's await"
    );
}

#[tokio::test]
async fn deleting_room_when_cross_room_child_is_leading_agent_of_its_own_room_reparents_to_person_never_self_or_helper(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-leading-child-to-person");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-lead-a", "wt-lead-a"))
        .unwrap();
    let (room_z, initial_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-lead-z", "wt-lead-z"))
        .unwrap();
    let child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("solo-leader-q")
                .with_parent(&parent_p),
        )
        .unwrap();
    let helper_g = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("solo-helper-g")
                .with_parent(&child_q),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    // Remove Room Z's original default agent so `child_q` IS itself the leading agent of Room Z
    // (with only its own helper `helper_g` below it).
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_z.id().to_string(),
            agent_id: initial_z.id().to_string(),
        }),
    )
    .await
    .expect("destroying initial default agent in Room Z must succeed");

    // Delete active Room A: `child_q` and `helper_g` MUST stay alive, and `child_q`'s new parent
    // MUST be `None` (the person) — never itself and never its own helper `helper_g`.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting active Room A must succeed");

    assert_eq!(router.runtime_state.end_orphaned_sub_agents().await, 0);
    let q_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .expect("leading cross-room child Q must stay alive when Room A is deleted");
    assert_eq!(
        q_after.parent_agent_id(),
        None,
        "when Q is itself the leading agent of its Room, its new parent must be the person (None), never itself or its own helper"
    );
    assert_ne!(q_after.parent_agent_id(), Some(child_q.id()));
    assert_ne!(q_after.parent_agent_id(), Some(helper_g.id()));
    assert_eq!(q_after.parent_room_id(), None);
    let g_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(helper_g.id())
        .expect("helper G must stay alive under Q");
    assert_eq!(g_after.parent_agent_id(), Some(child_q.id()));

    // Reboot: Q stays alive as root (person's agent) and G stays its child.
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
    let q_restarted = restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .expect("Q must survive restart as a leading agent");
    assert_eq!(q_restarted.parent_agent_id(), None);
    assert_eq!(
        restarted_router
            .runtime_state
            .owned
            .agent_store
            .get_agent(helper_g.id())
            .unwrap()
            .parent_agent_id(),
        Some(child_q.id())
    );
}

#[tokio::test]
async fn deleting_active_room_routes_open_cards_waits_and_finish_notices_of_surviving_cross_room_child_to_new_parent(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-delete-cards-waits-notices");
    let wt_a = home.join("wt-cwn-a");
    let wt_z = wt_a.join("wt-cwn-z");
    std::fs::create_dir_all(&wt_a).unwrap();
    std::fs::create_dir_all(&wt_z).unwrap();
    let mut config = test_config_in(&home);
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_a.to_string_lossy(),
            wt_a.to_string_lossy(),
        ))
        .unwrap();
    let (room_z, leader_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_z.to_string_lossy(),
            wt_z.to_string_lossy(),
        ))
        .unwrap();
    let child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(room_z.id(), "dev-stub").with_alias("cwn-child-q"))
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    router
        .runtime_state
        .owned
        .agent_store
        .set_parent_agent(
            child_q.id(),
            Some(crate::agent::AgentRef::for_child(&parent_p, room_z.id())),
        )
        .unwrap();

    // Give both old parent P and Room Z's leader Z Yolo so P holds Q's card before deletion and
    // Z can hold it immediately once Q is re-parented to Z.
    set_agent_yolo(&router, room_a.id(), parent_p.id()).await;
    set_agent_yolo(&router, room_z.id(), leader_z.id()).await;
    set_agent_yolo(&router, room_z.id(), leader_z.id()).await;
    let child_q_token = {
        let mut locked = router.app.lock().await;
        let _ = launch_test_provider(
            &mut locked,
            room_a.id(),
            parent_p.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _ = launch_test_provider(
            &mut locked,
            room_z.id(),
            leader_z.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        launch_test_provider(
            &mut locked,
            room_z.id(),
            child_q.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        )
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned()
    };

    // 1. Open permission card on Q held by P in Room A.
    let card_id = "card-q-moves-to-leader-z";
    let _rx = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            room_z.id(),
            agent_choice_card(card_id, child_q.id()),
        )
        .await
        .expect("creating open card on Q must succeed");
    assert!(
        held_cards(&router, room_z.id()).contains(card_id),
        "old parent P must hold Q's card before Room A is deleted"
    );

    // 2. Active working task on Q waiting for a reply from P in Room A.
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
                "prompt-cwn-q-wait",
                "att-cwn-q",
                child_q.id(),
                "working",
                crate::session::PromptStatus::Running,
            ),
            false,
        )
        .unwrap();
    let q_prompt_id = router
        .runtime_state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&room_z_snap, child_q.id())
        .expect("Q must have an active prompt")
        .id()
        .to_string();
    record_working_task(
        &router,
        room_z.owner_user_id(),
        room_z.id(),
        child_q.id(),
        &q_prompt_id,
    );
    let send_res = router
        .dispatch_authenticated_runtime_tool_call(
            &child_q_token,
            "chariox.send_agent_message",
            serde_json::json!({
                "room": room_a.id(),
                "agent": parent_p.id(),
                "message": "Need your reply before continuing",
                "reply_requested": true,
                "origin_prompt_id": q_prompt_id,
            }),
        )
        .await
        .expect("sending reply_requested message from Q to P must succeed");
    assert!(send_res.ok, "send_agent_message must succeed: {send_res:?}");

    // Delete ACTIVE Room A.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting active Room A must succeed");

    // Q stays alive and belongs to the person (`None`), staying visible in Room Z.
    let q_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .expect("Q must stay alive when active Room A is deleted");
    assert_eq!(q_after.parent_agent_id(), None);
    assert!(q_after.is_room_agent());
    assert_eq!(q_after.parent_room_id(), None);

    // Open card moved immediately to the person (never held by leader_z).
    assert!(
        !held_cards(&router, room_z.id()).contains(card_id),
        "Q's open card must now belong to the person, not another agent"
    );
    assert!(
        person_inbox_ids(&router, room_z.id())
            .await
            .contains(card_id),
        "Q's open card must appear in the person's inbox"
    );
    let leader_inbox_after_delete = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_inbox(room_z.id(), leader_z.id(), 0)
        .unwrap();
    assert!(
        !leader_inbox_after_delete.iter().any(|ev| {
            ev.kind == "child_decision" && ev.payload["interaction_id"].as_str() == Some(card_id)
        }),
        "Room Z's lead must NOT receive child_decision for Q; inbox={leader_inbox_after_delete:?}"
    );

    // Q's open reply wait on deleted P settled immediately as `source_lost` (nothing waits on P).
    let q_inbox = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_inbox(room_z.id(), child_q.id(), 0)
        .unwrap();
    assert!(
        q_inbox.iter().any(|ev| ev.kind == "source_lost"),
        "Q's wait on deleted P must settle as source_lost; inbox={q_inbox:?}"
    );

    // Subsequent finish notice from Q does NOT go to leader_z (Q belongs to the person).
    let q_task = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_tasks(Some(room_z.id()), Some(child_q.id()))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == q_prompt_id)
        .expect("Q's task must still exist");
    router
        .runtime_state
        .announce_child_finished(
            &q_task,
            None,
            Some(&serde_json::json!({ "text": "completed under person" })),
        )
        .await
        .expect("announcing Q's finish must succeed");
    let leader_inbox_after_finish = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_inbox(room_z.id(), leader_z.id(), 0)
        .unwrap();
    assert!(
        !leader_inbox_after_finish
            .iter()
            .any(|ev| ev.kind == "child_finished" && ev.source_id == child_q.id()),
        "Room Z's lead must NOT receive child_finished for Q; inbox={leader_inbox_after_finish:?}"
    );
}

#[tokio::test]
async fn interrupted_room_deletion_reparents_cross_room_child_on_sweep_and_restart_without_ending_it(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-interrupted-delete-reparent");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    // Case 1 (sweep): Room A1 crashed right after `session.deleted` before reparenting Q1 (Room Z1
    // has leader_z1) and solo Q_solo (Room Z_solo has only Q_solo + its helper G_solo).
    let (room_a1, parent_p1) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-int-a1", "wt-int-a1"))
        .unwrap();
    let (room_a2, parent_p2) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-int-a2", "wt-int-a2"))
        .unwrap();
    let (room_z1, leader_z1) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-int-z1", "wt-int-z1"))
        .unwrap();
    let (room_z_solo, initial_z_solo) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-int-zsolo", "wt-int-zsolo"))
        .unwrap();

    let child_q1 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z1.id(), "dev-stub")
                .with_alias("int-q1")
                .with_parent(&parent_p1),
        )
        .unwrap();
    let child_q2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z1.id(), "dev-stub")
                .with_alias("int-q2-restart")
                .with_parent(&parent_p2),
        )
        .unwrap();
    let child_solo = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z_solo.id(), "dev-stub")
                .with_alias("int-solo")
                .with_parent(&parent_p1),
        )
        .unwrap();
    let helper_solo = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z_solo.id(), "dev-stub")
                .with_alias("int-solo-helper")
                .with_parent(&child_solo),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_z_solo.id().to_string(),
            agent_id: initial_z_solo.id().to_string(),
        }),
    )
    .await
    .unwrap();

    // Simulate crash right after `session.deleted` for Room A1 (before reparenting ran):
    let snap_a1 = router
        .runtime_state
        .owned
        .session_end_snapshot(room_a1.id())
        .unwrap();
    router
        .runtime_state
        .owned
        .durable_state_store
        .append_event(
            "session.deleted",
            Some(room_a1.id().to_string()),
            serde_json::json!({ "session": snap_a1 }),
        )
        .unwrap();
    let _ = router.runtime_state.owned.delete_session(room_a1).unwrap();

    // (a) Periodic sweep must end 0 agents and detach Q1 -> None and child_solo -> None.
    assert_eq!(
        router.runtime_state.end_orphaned_sub_agents().await,
        0,
        "sweep must detach cross-room children of deleted Room A1 instead of ending them"
    );
    let q1_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q1.id())
        .expect("Q1 must survive sweep after interrupted Room A1 deletion");
    assert_eq!(q1_after.parent_agent_id(), None);
    assert!(q1_after.is_room_agent());
    assert_eq!(q1_after.parent_room_id(), None);
    let solo_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_solo.id())
        .expect("solo Q must survive sweep after interrupted Room A1 deletion");
    assert_eq!(solo_after.parent_agent_id(), None);
    assert_eq!(
        router
            .runtime_state
            .owned
            .agent_store
            .get_agent(helper_solo.id())
            .unwrap()
            .parent_agent_id(),
        Some(child_solo.id())
    );

    // (b) Simulate crash right after `session.deleted` for Room A2, then reboot kernel:
    let snap_a2 = router
        .runtime_state
        .owned
        .session_end_snapshot(room_a2.id())
        .unwrap();
    router
        .runtime_state
        .owned
        .durable_state_store
        .append_event(
            "session.deleted",
            Some(room_a2.id().to_string()),
            serde_json::json!({ "session": snap_a2 }),
        )
        .unwrap();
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
        "startup recovery must reparent cross-room children of deleted Room A2 instead of ending them"
    );
    let q2_after = restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q2.id())
        .expect("Q2 must survive kernel restart after interrupted Room A2 deletion");
    assert_eq!(q2_after.parent_agent_id(), None);
    assert!(q2_after.is_room_agent());
    assert_eq!(q2_after.parent_room_id(), None);
    let _ = leader_z1;
}

#[tokio::test]
async fn deleting_single_agent_ends_same_room_children_and_keeps_other_room_children_mid_turn_routing_next_result_to_new_parent(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-single-agent-delete");
    let wt_a = home.join("wt-sdel-a");
    let wt_z = wt_a.join("wt-sdel-z");
    let wt_solo = wt_a.join("wt-sdel-solo");
    for dir in [&wt_a, &wt_z, &wt_solo] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let mut config = test_config_in(&home);
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_a.to_string_lossy(),
            wt_a.to_string_lossy(),
        ))
        .unwrap();
    let same_room_child_s = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_a.id(), "dev-stub").with_alias("sdel-same-room-child"),
        )
        .unwrap();
    let same_room_grandchild_sg = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_a.id(), "dev-stub")
                .with_alias("sdel-same-room-grandchild"),
        )
        .unwrap();

    let (room_z, leader_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_z.to_string_lossy(),
            wt_z.to_string_lossy(),
        ))
        .unwrap();
    let child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(room_z.id(), "dev-stub").with_alias("sdel-cross-q"))
        .unwrap();
    let helper_h = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub").with_alias("sdel-cross-helper"),
        )
        .unwrap();
    let child_t = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("sdel-cross-from-same-room-child"),
        )
        .unwrap();

    let (room_solo, initial_solo) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_solo.to_string_lossy(),
            wt_solo.to_string_lossy(),
        ))
        .unwrap();
    let solo_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(room_solo.id(), "dev-stub").with_alias("sdel-solo-q"))
        .unwrap();
    let solo_helper = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_solo.id(), "dev-stub").with_alias("sdel-solo-helper"),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    router
        .runtime_state
        .owned
        .agent_store
        .set_parent_agent(
            same_room_child_s.id(),
            Some(crate::agent::AgentRef::for_child(&parent_p, room_a.id())),
        )
        .unwrap();
    router
        .runtime_state
        .owned
        .agent_store
        .set_parent_agent(
            same_room_grandchild_sg.id(),
            Some(crate::agent::AgentRef::for_child(
                &same_room_child_s,
                room_a.id(),
            )),
        )
        .unwrap();
    router
        .runtime_state
        .owned
        .agent_store
        .set_parent_agent(
            child_q.id(),
            Some(crate::agent::AgentRef::for_child(&parent_p, room_z.id())),
        )
        .unwrap();
    router
        .runtime_state
        .owned
        .agent_store
        .set_parent_agent(
            helper_h.id(),
            Some(crate::agent::AgentRef::for_child(&child_q, room_z.id())),
        )
        .unwrap();
    router
        .runtime_state
        .owned
        .agent_store
        .set_parent_agent(
            child_t.id(),
            Some(crate::agent::AgentRef::for_child(
                &same_room_child_s,
                room_z.id(),
            )),
        )
        .unwrap();
    router
        .runtime_state
        .owned
        .agent_store
        .set_parent_agent(
            solo_q.id(),
            Some(crate::agent::AgentRef::for_child(&parent_p, room_solo.id())),
        )
        .unwrap();
    router
        .runtime_state
        .owned
        .agent_store
        .set_parent_agent(
            solo_helper.id(),
            Some(crate::agent::AgentRef::for_child(&solo_q, room_solo.id())),
        )
        .unwrap();
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_solo.id().to_string(),
            agent_id: initial_solo.id().to_string(),
        }),
    )
    .await
    .unwrap();

    // Give `child_q` custom execution mode and persist a transcript entry in Room Z so we verify
    // its settings and history stay intact.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::UpdateAgentConfig(UpdateAgentConfigRequest {
            session_id: room_z.id().to_string(),
            agent_id: child_q.id().to_string(),
            instructions: None,
            max_context_tokens: None,
            clear_max_context_tokens: false,
            execution_mode: Some(crate::provider::AgentExecutionMode::Plan),
            clear_execution_mode: false,
            permission_level: None,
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
    .unwrap();
    router
        .runtime_state
        .owned
        .operational_history_store
        .append_transcript(
            &crate::history::SessionHistoryEntry::user_prompt(
                room_z.id(),
                "att-sdel-q",
                child_q.id(),
                "keep-single-delete-history",
            ),
            crate::history::HistoryEventTurnContext::default(),
        )
        .unwrap();

    set_agent_yolo(&router, room_a.id(), parent_p.id()).await;
    set_agent_yolo(&router, room_z.id(), leader_z.id()).await;
    let child_q_token = {
        let mut locked = router.app.lock().await;
        let _ = launch_test_provider(
            &mut locked,
            room_a.id(),
            parent_p.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _ = launch_test_provider(
            &mut locked,
            room_z.id(),
            leader_z.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        launch_test_provider(
            &mut locked,
            room_z.id(),
            child_q.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        )
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned()
    };

    // Open permission card on `child_q` held by `parent_p` before deletion.
    let card_id = "card-sdel-q-moves-to-leader-z";
    let _rx = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            room_z.id(),
            agent_choice_card(card_id, child_q.id()),
        )
        .await
        .expect("creating open card on Q must succeed");

    // Put `child_q` mid-turn (Running prompt + Working task + open reply wait on `parent_p`).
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
                "prompt-sdel-q-midturn",
                "att-sdel-q",
                child_q.id(),
                "mid-turn work",
                crate::session::PromptStatus::Running,
            ),
            false,
        )
        .unwrap();
    let q_prompt_id = router
        .runtime_state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&room_z_snap, child_q.id())
        .expect("Q must have an active running prompt")
        .id()
        .to_string();
    record_working_task(
        &router,
        room_z.owner_user_id(),
        room_z.id(),
        child_q.id(),
        &q_prompt_id,
    );
    let send_res = router
        .dispatch_authenticated_runtime_tool_call(
            &child_q_token,
            "chariox.send_agent_message",
            serde_json::json!({
                "room": room_a.id(),
                "agent": parent_p.id(),
                "message": "Waiting for single-deleted parent",
                "reply_requested": true,
                "origin_prompt_id": q_prompt_id,
            }),
        )
        .await
        .expect("sending reply_requested message from Q to P must succeed");
    assert!(send_res.ok, "send_agent_message must succeed: {send_res:?}");

    // Delete ONE single agent `parent_p` in Room A (Room A itself stays alive).
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_a.id().to_string(),
            agent_id: parent_p.id().to_string(),
        }),
    )
    .await
    .expect("deleting single agent P must succeed");

    // Same-room subtree in Room A ends; Room A itself stays alive.
    assert!(router
        .runtime_state
        .owned
        .session_store
        .get_session(room_a.id())
        .is_ok());
    for gone in [
        parent_p.id(),
        same_room_child_s.id(),
        same_room_grandchild_sg.id(),
    ] {
        assert!(
            router
                .runtime_state
                .owned
                .agent_store
                .get_agent(gone)
                .is_err(),
            "same-room agent {gone} must end when its parent is deleted"
        );
    }

    // Cross-room children in Room Z (`child_q` mid-turn + `child_t`) stay alive, keep settings &
    // history, and belong to the person (`None`), staying visible in Room Z.
    let q_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_q.id())
        .expect("cross-room child Q must stay alive when single agent P is deleted");
    assert_eq!(q_after.alias(), Some("sdel-cross-q"));
    assert_eq!(
        q_after.execution_mode_override(),
        Some(crate::provider::AgentExecutionMode::Plan)
    );
    assert_eq!(q_after.parent_agent_id(), None);
    assert!(q_after.is_room_agent());
    assert_eq!(q_after.parent_room_id(), None);
    assert!(
        router
            .runtime_state
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&room_z_snap, child_q.id())
            .is_some(),
        "mid-turn cross-room child Q must keep running its active turn"
    );
    assert!(
        router
            .runtime_state
            .owned
            .operational_history_store
            .load_session_history_entries(room_z.id(), Some(child_q.id()))
            .unwrap()
            .iter()
            .any(|entry| entry.text.contains("keep-single-delete-history")),
        "cross-room child Q must keep its transcript history"
    );
    assert_eq!(
        router
            .runtime_state
            .owned
            .agent_store
            .get_agent(helper_h.id())
            .expect("helper H must stay alive under Q")
            .parent_agent_id(),
        Some(child_q.id())
    );
    let t_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(child_t.id())
        .expect("cross-room child T of ended same-room child S must stay alive");
    assert_eq!(t_after.parent_agent_id(), None);
    assert!(t_after.is_room_agent());
    assert_eq!(t_after.parent_room_id(), None);

    // Solo cross-room child in Room Solo gets person (`None`), never itself or its helper.
    let solo_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(solo_q.id())
        .expect("solo cross-room child must stay alive");
    assert_eq!(solo_after.parent_agent_id(), None);
    assert_eq!(solo_after.parent_room_id(), None);
    assert_eq!(
        router
            .runtime_state
            .owned
            .agent_store
            .get_agent(solo_helper.id())
            .expect("solo helper must stay alive under solo_q")
            .parent_agent_id(),
        Some(solo_q.id())
    );

    // Open card moved to the person (never held by leader_z) and wait on deleted `parent_p`
    // settled as `source_lost`.
    assert!(
        !held_cards(&router, room_z.id()).contains(card_id),
        "Q's open card must belong to the person after single-agent delete"
    );
    assert!(
        person_inbox_ids(&router, room_z.id())
            .await
            .contains(card_id),
        "Q's open card must appear in the person's inbox"
    );
    let leader_inbox_after_delete = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_inbox(room_z.id(), leader_z.id(), 0)
        .unwrap();
    assert!(
        !leader_inbox_after_delete.iter().any(|ev| {
            ev.kind == "child_decision" && ev.payload["interaction_id"].as_str() == Some(card_id)
        }),
        "Room Z's lead must NOT receive child_decision for Q; inbox={leader_inbox_after_delete:?}"
    );
    let q_inbox = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_inbox(room_z.id(), child_q.id(), 0)
        .unwrap();
    assert!(
        q_inbox.iter().any(|ev| ev.kind == "source_lost"),
        "Q's wait on single-deleted P must settle as source_lost; inbox={q_inbox:?}"
    );

    // Next result from Q does NOT go to leader_z (Q belongs to the person).
    let q_task = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_tasks(Some(room_z.id()), Some(child_q.id()))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == q_prompt_id)
        .expect("Q's mid-turn task must still exist");
    router
        .runtime_state
        .announce_child_finished(
            &q_task,
            None,
            Some(&serde_json::json!({ "text": "next result after single-agent delete" })),
        )
        .await
        .expect("announcing Q's finish must succeed");
    let leader_inbox_after_finish = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_inbox(room_z.id(), leader_z.id(), 0)
        .unwrap();
    assert!(
        !leader_inbox_after_finish
            .iter()
            .any(|ev| ev.kind == "child_finished" && ev.source_id == child_q.id()),
        "Room Z's lead must NOT receive child_finished for Q; inbox={leader_inbox_after_finish:?}"
    );
}

#[tokio::test]
async fn deleting_agents_along_three_room_chain_ends_only_same_room_and_reparents_next_room_across_restart(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-three-room-chain");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    // Room A (P + same-room helper A_h) -> Room B (Q + same-room helper B_h, with lead leader_b)
    // -> Room C (R + same-room helper C_h, solo lead after initial_c is removed).
    let (room_a, agent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-chain-a", "wt-chain-a"))
        .unwrap();
    let helper_a = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_a.id(), "dev-stub")
                .with_alias("chain-a-helper")
                .with_parent(&agent_p),
        )
        .unwrap();

    let (room_b, leader_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-chain-b", "wt-chain-b"))
        .unwrap();
    let agent_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_b.id(), "dev-stub")
                .with_alias("chain-b-q")
                .with_parent(&agent_p),
        )
        .unwrap();
    let helper_b = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_b.id(), "dev-stub")
                .with_alias("chain-b-helper")
                .with_parent(&agent_q),
        )
        .unwrap();

    let (room_c, initial_c) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-chain-c", "wt-chain-c"))
        .unwrap();
    let agent_r = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_c.id(), "dev-stub")
                .with_alias("chain-c-r")
                .with_parent(&agent_q),
        )
        .unwrap();
    let helper_c = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_c.id(), "dev-stub")
                .with_alias("chain-c-helper")
                .with_parent(&agent_r),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_c.id().to_string(),
            agent_id: initial_c.id().to_string(),
        }),
    )
    .await
    .unwrap();

    // 1. Delete P in Room A: P and helper_a end; Q stays (reparented to leader_b), B_h stays under
    //    Q; R stays (still under Q in Room B), C_h stays under R.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_a.id().to_string(),
            agent_id: agent_p.id().to_string(),
        }),
    )
    .await
    .expect("deleting P in Room A must succeed");

    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(agent_p.id())
        .is_err());
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(helper_a.id())
        .is_err());
    let q_after_p = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(agent_q.id())
        .expect("Q in Room B must survive deleting P in Room A");
    assert_eq!(q_after_p.parent_agent_id(), None);
    assert!(q_after_p.is_room_agent());
    assert_eq!(q_after_p.parent_room_id(), None);
    assert_eq!(
        router
            .runtime_state
            .owned
            .agent_store
            .get_agent(helper_b.id())
            .expect("helper_b must stay under Q")
            .parent_agent_id(),
        Some(agent_q.id())
    );
    let r_after_p = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(agent_r.id())
        .expect("R in Room C must survive deleting P in Room A");
    assert_eq!(r_after_p.parent_agent_id(), Some(agent_q.id()));
    assert_eq!(r_after_p.parent_room_id(), Some(room_b.id()));
    assert_eq!(
        router
            .runtime_state
            .owned
            .agent_store
            .get_agent(helper_c.id())
            .expect("helper_c must stay under R")
            .parent_agent_id(),
        Some(agent_r.id())
    );

    // Restart after deleting P: Q (person-owned) and R (under Q) must stay intact.
    drop(router);
    let restarted_1 = reboot_after_owner_release(config.clone()).await;
    let router_1 = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted_1)), 4);
    assert_eq!(router_1.runtime_state.end_orphaned_sub_agents().await, 0);
    assert_eq!(
        router_1
            .runtime_state
            .owned
            .agent_store
            .get_agent(agent_q.id())
            .expect("Q must survive restart after P deleted")
            .parent_agent_id(),
        None
    );
    let r_restarted_1 = router_1
        .runtime_state
        .owned
        .agent_store
        .get_agent(agent_r.id())
        .expect("R must survive restart after P deleted");
    assert_eq!(r_restarted_1.parent_agent_id(), Some(agent_q.id()));
    assert_eq!(r_restarted_1.parent_room_id(), Some(room_b.id()));

    // 2. Now delete Q in Room B: Q and helper_b end (leader_b stays); R in Room C stays alive and
    //    gets person (`None`, since R is Room C's solo leading agent), while helper_c stays under R.
    dispatch_as_owner(
        &router_1,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_b.id().to_string(),
            agent_id: agent_q.id().to_string(),
        }),
    )
    .await
    .expect("deleting Q in Room B must succeed");

    assert!(router_1
        .runtime_state
        .owned
        .agent_store
        .get_agent(agent_q.id())
        .is_err());
    assert!(router_1
        .runtime_state
        .owned
        .agent_store
        .get_agent(helper_b.id())
        .is_err());
    assert!(router_1
        .runtime_state
        .owned
        .agent_store
        .get_agent(leader_b.id())
        .is_ok());
    let r_after_q = router_1
        .runtime_state
        .owned
        .agent_store
        .get_agent(agent_r.id())
        .expect("R in Room C must survive deleting Q in Room B");
    assert_eq!(r_after_q.parent_agent_id(), None);
    assert_eq!(r_after_q.parent_room_id(), None);
    assert_eq!(
        router_1
            .runtime_state
            .owned
            .agent_store
            .get_agent(helper_c.id())
            .expect("helper_c must stay under R")
            .parent_agent_id(),
        Some(agent_r.id())
    );

    // Restart after deleting Q: R stays alive as Room C's leading agent and helper_c stays under R.
    drop(router_1);
    let restarted_2 = reboot_after_owner_release(config.clone()).await;
    let router_2 = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted_2)), 4);
    assert_eq!(router_2.runtime_state.end_orphaned_sub_agents().await, 0);
    let r_restarted_2 = router_2
        .runtime_state
        .owned
        .agent_store
        .get_agent(agent_r.id())
        .expect("R must survive restart after Q deleted");
    assert_eq!(r_restarted_2.parent_agent_id(), None);
    assert_eq!(
        router_2
            .runtime_state
            .owned
            .agent_store
            .get_agent(helper_c.id())
            .expect("helper_c must survive restart under R")
            .parent_agent_id(),
        Some(agent_r.id())
    );
}

#[tokio::test]
async fn interrupted_single_agent_deletion_reparents_cross_room_child_and_ends_same_room_child_on_sweep_and_restart(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-interrupted-single-delete");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, parent_p1) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-isd-a", "wt-isd-a"))
        .unwrap();
    let parent_p2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(room_a.id(), "dev-stub").with_alias("isd-p2"))
        .unwrap();
    let same_s1 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_a.id(), "dev-stub")
                .with_alias("isd-same-s1")
                .with_parent(&parent_p1),
        )
        .unwrap();
    let same_s2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_a.id(), "dev-stub")
                .with_alias("isd-same-s2")
                .with_parent(&parent_p2),
        )
        .unwrap();

    let (room_z, leader_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-isd-z", "wt-isd-z"))
        .unwrap();
    let cross_q1 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("isd-cross-q1")
                .with_parent(&parent_p1),
        )
        .unwrap();
    let cross_q2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("isd-cross-q2")
                .with_parent(&parent_p2),
        )
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let owner = room_a.owner_user_id().to_string();

    // (a) Simulate crash right after `destroy_one_agent(parent_p1)` (before reparenting Q1 or
    //     destroying same-room child S1): sweep must end S1 (1 agent) and reparent Q1 -> leader_z.
    router
        .runtime_state
        .destroy_one_agent(parent_p1.id(), &owner, false)
        .await
        .unwrap();
    assert_eq!(
        router.runtime_state.end_orphaned_sub_agents().await,
        1,
        "sweep must end only the same-room child S1, not cross-room child Q1"
    );
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(same_s1.id())
        .is_err());
    let q1_after = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(cross_q1.id())
        .expect("cross-room child Q1 must survive interrupted single-agent delete sweep");
    assert_eq!(q1_after.parent_agent_id(), None);
    assert!(q1_after.is_room_agent());
    assert_eq!(q1_after.parent_room_id(), None);

    // (b) Simulate crash right after `destroy_one_agent(parent_p2)`, then reboot kernel:
    //     startup recovery must end only same-room S2 (1 agent) and reparent Q2 -> leader_z.
    router
        .runtime_state
        .destroy_one_agent(parent_p2.id(), &owner, false)
        .await
        .unwrap();
    drop(router);

    let restarted = reboot_after_owner_release(config.clone()).await;
    let restarted_router =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(restarted)), 4);
    assert_eq!(
        restarted_router
            .runtime_state
            .end_orphaned_sub_agents()
            .await,
        1,
        "startup recovery must end only same-room S2, not cross-room Q2"
    );
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(same_s2.id())
        .is_err());
    let q2_after = restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(cross_q2.id())
        .expect(
            "cross-room child Q2 must survive kernel restart after interrupted single-agent delete",
        );
    assert_eq!(q2_after.parent_agent_id(), None);
    assert!(q2_after.is_room_agent());
    assert_eq!(q2_after.parent_room_id(), None);
    let _ = leader_z;
}

/// 3-Room chain P (Room A) -> X (Room B, closed) -> Z (Room C), where P holds
/// Z's open card and Room B was already closed (so X is no longer in `agent_store`). Deleting
/// Room A (or deleting P directly) must move Z's open card off the deleted holder P up to the
/// person — never leaving Z's card stranded on a deleted holder.
#[tokio::test]
async fn three_room_chain_with_closed_middle_room_hands_up_open_card_on_room_delete_and_agent_delete(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-3chain-closed-mid");
    let wt_a1 = home.join("wt-3c-a1");
    let wt_b1 = home.join("wt-3c-b1");
    let wt_c1 = home.join("wt-3c-c1");
    let wt_a2 = home.join("wt-3c-a2");
    let wt_b2 = home.join("wt-3c-b2");
    let wt_c2 = home.join("wt-3c-c2");
    for wt in [&wt_a1, &wt_b1, &wt_c1, &wt_a2, &wt_b2, &wt_c2] {
        std::fs::create_dir_all(wt).unwrap();
    }
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");

    // Chain 1 (for Room A delete): P1 (Room A1, Yolo) -> X1 (Room B1, Required) -> Z1 (Room C1, Required)
    let (room_a1, mut parent_p1) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_a1.to_string_lossy(),
            wt_a1.to_string_lossy(),
        ))
        .unwrap();
    parent_p1.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
    app.agents_mut().restore_agent(parent_p1.clone());

    let (room_b1, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_b1.to_string_lossy(),
            wt_b1.to_string_lossy(),
        ))
        .unwrap();
    let mut mid_x1 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_b1.id(), "dev-stub")
                .with_alias("chain1-mid-x1")
                .with_parent(&parent_p1),
        )
        .unwrap();
    mid_x1.set_permission_level_override(Some(AgentPermissionLevel::Required));
    app.agents_mut().restore_agent(mid_x1.clone());

    let (room_c1, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_c1.to_string_lossy(),
            wt_c1.to_string_lossy(),
        ))
        .unwrap();
    let mut leaf_z1 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_c1.id(), "dev-stub")
                .with_alias("chain1-leaf-z1")
                .with_parent(&mid_x1),
        )
        .unwrap();
    leaf_z1.set_permission_level_override(Some(AgentPermissionLevel::Required));
    app.agents_mut().restore_agent(leaf_z1.clone());

    // Chain 2 (for direct P2 delete): P2 (Room A2, Yolo) -> X2 (Room B2, Required) -> Z2 (Room C2, Required)
    let (room_a2, mut parent_p2) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_a2.to_string_lossy(),
            wt_a2.to_string_lossy(),
        ))
        .unwrap();
    parent_p2.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
    app.agents_mut().restore_agent(parent_p2.clone());
    // Add a sibling root in Room A2 so deleting P2 leaves Room A2 alive.
    let _sibling_a2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(room_a2.id(), "dev-stub").with_alias("chain2-sib"))
        .unwrap();

    let (room_b2, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_b2.to_string_lossy(),
            wt_b2.to_string_lossy(),
        ))
        .unwrap();
    let mut mid_x2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_b2.id(), "dev-stub")
                .with_alias("chain2-mid-x2")
                .with_parent(&parent_p2),
        )
        .unwrap();
    mid_x2.set_permission_level_override(Some(AgentPermissionLevel::Required));
    app.agents_mut().restore_agent(mid_x2.clone());

    let (room_c2, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_c2.to_string_lossy(),
            wt_c2.to_string_lossy(),
        ))
        .unwrap();
    let mut leaf_z2 = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_c2.id(), "dev-stub")
                .with_alias("chain2-leaf-z2")
                .with_parent(&mid_x2),
        )
        .unwrap();
    leaf_z2.set_permission_level_override(Some(AgentPermissionLevel::Required));
    app.agents_mut().restore_agent(leaf_z2.clone());

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    {
        let mut locked = router.app.lock().await;
        let _ = launch_test_provider(
            &mut locked,
            room_a1.id(),
            parent_p1.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
        let _ = launch_test_provider(
            &mut locked,
            room_a2.id(),
            parent_p2.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
    }

    // Raise open cards for Z1 (held by P1 because X1 is Required) and Z2 (held by P2).
    let card1 = "card-3chain-room-delete";
    let _rx1 = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            room_c1.id(),
            agent_choice_card(card1, leaf_z1.id()),
        )
        .await
        .expect("creating Z1 interaction");
    assert!(router
        .runtime_state
        .owned
        .decisions_held_by(parent_p1.id())
        .contains(&card1.to_string()));

    let card2 = "card-3chain-agent-delete";
    let _rx2 = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            room_c2.id(),
            agent_choice_card(card2, leaf_z2.id()),
        )
        .await
        .expect("creating Z2 interaction");
    assert!(router
        .runtime_state
        .owned
        .decisions_held_by(parent_p2.id())
        .contains(&card2.to_string()));

    // Close BOTH middle Rooms B1 and B2: X1 and X2 leave agent_store, while P1 and P2 still hold
    // Z1's and Z2's open cards.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: room_b1.id().to_string(),
        }),
    )
    .await
    .unwrap();
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: room_b2.id().to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(mid_x1.id())
        .is_err());
    assert!(router
        .runtime_state
        .owned
        .decisions_held_by(parent_p1.id())
        .contains(&card1.to_string()));
    assert!(router
        .runtime_state
        .owned
        .decisions_held_by(parent_p2.id())
        .contains(&card2.to_string()));

    // (a) Delete Room A1: Z1's card must leave deleted holder P1 and move to the person.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a1.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .unwrap();
    assert!(
        !held_cards(&router, room_c1.id()).contains(card1),
        "deleting Room A1 must hand up Z1's open card even when middle Room B1 was already closed"
    );
    assert!(
        router
            .runtime_state
            .owned
            .decisions_held_by(parent_p1.id())
            .is_empty(),
        "deleted holder P1 must not retain Z1's open card"
    );

    // (b) Delete P2 directly: Z2's card must leave deleted holder P2 and move to the person.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_a2.id().to_string(),
            agent_id: parent_p2.id().to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(
        !held_cards(&router, room_c2.id()).contains(card2),
        "deleting P2 directly must hand up Z2's open card even when middle Room B2 was already closed"
    );
    assert!(
        router
            .runtime_state
            .owned
            .decisions_held_by(parent_p2.id())
            .is_empty(),
        "deleted holder P2 must not retain Z2's open card"
    );
}

/// When `move_room_subtree_decisions` hands an open ask card from a departing
/// cross-room parent to the person (`DecisionHolder::User`), the person is alerted via
/// `alert_owner_of_ask` (emitting the "Agent needs your action" notification).
#[tokio::test]
async fn reparent_to_person_alerts_owner_when_card_moves_to_user() {
    let home = crate::test_support::TestTempDir::new("cross-room-alert-owner-on-reparent");
    let wt_a = home.join("wt-alert-a");
    let wt_z = home.join("wt-alert-z");
    std::fs::create_dir_all(&wt_a).unwrap();
    std::fs::create_dir_all(&wt_z).unwrap();
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");

    let (room_a, mut parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_a.to_string_lossy(),
            wt_a.to_string_lossy(),
        ))
        .unwrap();
    parent_p.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
    app.agents_mut().restore_agent(parent_p.clone());

    let (room_z, initial_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_z.to_string_lossy(),
            wt_z.to_string_lossy(),
        ))
        .unwrap();
    let mut child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("alert-child-q")
                .with_parent(&parent_p),
        )
        .unwrap();
    child_q.set_permission_level_override(Some(AgentPermissionLevel::Required));
    app.agents_mut().restore_agent(child_q.clone());

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    {
        let mut locked = router.app.lock().await;
        let _ = launch_test_provider(
            &mut locked,
            room_a.id(),
            parent_p.id(),
            "dev-stub",
            "dev-stub",
            "room-model",
        );
    }
    // Remove initial_z so Q becomes top-level under the person when Room A is deleted.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_z.id().to_string(),
            agent_id: initial_z.id().to_string(),
        }),
    )
    .await
    .unwrap();

    // Subscribe an owner grant to Room Z's "Agent needs your action" source so we verify
    // `alert_owner_of_ask` fires only when the card moves to the person.
    let grant = router
        .runtime_state
        .insert_access_grant_for_test(room_z.id());
    let target = crate::local::EventTarget {
        kernel: router
            .runtime_state
            .owned
            .config_projection
            .snapshot()
            .daemon_id,
        session_id: room_z.id().to_string(),
        agent_id: Some(child_q.id().to_string()),
    };
    router
        .runtime_state
        .subscribe_outside_part(&grant, true, vec![target])
        .unwrap();
    let owner = room_z.owner_user_id().to_owned();
    let source =
        crate::runtime::state::owner_action_notifications::owner_action_source(&room_z).source_id;
    router
        .runtime_state
        .followable_notification_sources(&owner)
        .unwrap();
    router
        .runtime_state
        .follow_notification_sources(&grant, &owner, &[source])
        .unwrap();

    // Arm an async ask card on Q's working task so `alert_owner_of_ask` emits a notification
    // only once the card reaches the person.
    record_working_task(&router, &owner, room_z.id(), child_q.id(), "prompt-alert-q");
    let task_q = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_turn_task(room_z.id(), child_q.id(), "prompt-alert-q")
        .unwrap()
        .expect("working task for Q");
    let card_id = "card-alert-on-move-to-user";
    let question = RuntimeInteraction::new(
        card_id,
        child_q.id(),
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Info,
        Some("Need direction".to_string()),
        "How should I proceed?",
        vec![RuntimeInteractionChoice::new(
            "proceed",
            "Proceed",
            "proceed",
            Some(RuntimeInteractionChoiceStyle::Primary),
        )],
        None,
        None,
        None,
    )
    .with_question_reply(crate::session::RuntimeInteractionCustomChoice::new(
        "text",
        "Answer",
        None,
        Some(1),
        Some(2000),
    ));
    router
        .runtime_state
        .arm_interaction_wake_for_task(&task_q, question)
        .expect("arming Q ask card");
    assert!(
        router
            .runtime_state
            .owned
            .decisions_held_by(parent_p.id())
            .contains(&card_id.to_string()),
        "P initially holds Q's ask card"
    );

    let alert_count = || -> usize {
        router.runtime_state.owned.route_workflow_notifications();
        router
            .runtime_state
            .outside_store()
            .outside_list(&grant, Some(0), 100)
            .unwrap()
            .unwrap()
            .events
            .into_iter()
            .filter_map(|event| match event.value {
                crate::local::OutsideEventValue::Notification { output, .. } => {
                    serde_json::from_str::<serde_json::Value>(output.message()).ok()
                }
                _ => None,
            })
            .filter(|payload| {
                payload.get("interaction_id").and_then(|v| v.as_str()) == Some(card_id)
            })
            .count()
    };
    assert_eq!(
        alert_count(),
        0,
        "owner must not be alerted while parent P holds Q's card"
    );

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .unwrap();

    assert!(
        !held_cards(&router, room_z.id()).contains(card_id),
        "Q's card must be held by the person after Room A is deleted"
    );
    assert!(
        alert_count() >= 1,
        "owner must be alerted via alert_owner_of_ask when move_room_subtree_decisions hands Q's card to the person"
    );
}

/// An incoming `RelayPeerRequest::DeleteRoomPeer` from another kernel must
/// never destroy an existing peer agent living in a Room on this kernel.
#[tokio::test]
async fn delete_room_peer_request_from_another_kernel_keeps_existing_peer_alive() {
    let home = crate::test_support::TestTempDir::new("cross-room-delete-peer-keep-alive");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");

    let (room_b, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-drp-b", "wt-drp-b"))
        .unwrap();
    let remote_kernel = "kernel-remote-creator";
    let request_id = "spawn-req-3202-keep";
    let spawn_key =
        crate::runtime::state::peer_agent_inbound::peer_spawn_key(remote_kernel, request_id);
    let mut peer = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(room_b.id(), "dev-stub").with_alias("remote-spawned"))
        .unwrap();
    peer.set_spawn_key(Some(spawn_key));
    app.agents_mut().restore_agent(peer.clone());

    let owner = room_b.owner_user_id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let response = router
        .delete_room_peer(
            remote_kernel,
            &owner,
            crate::transport::relay_peer::RelayPeerRequest::DeleteRoomPeer {
                protocol_version: crate::transport::relay_peer::PEER_AGENT_PROTOCOL_VERSION,
                request_id: request_id.to_string(),
                sender: crate::transport::relay_peer::PeerAgentStamp {
                    kernel_id: remote_kernel.to_string(),
                    room_id: "remote-room-a".to_string(),
                    agent_id: "remote-parent-p".to_string(),
                },
            },
        )
        .await
        .expect("DeleteRoomPeer must succeed cleanly");
    assert!(matches!(
        response,
        crate::transport::relay_peer::RelayPeerResponse::RoomPeerDeleted {
            duplicate: false,
            ..
        }
    ));
    assert!(
        router
            .runtime_state
            .owned
            .agent_store
            .get_agent(peer.id())
            .is_ok(),
        "DeleteRoomPeer from another kernel must keep the existing peer alive in its Room"
    );
}

/// A surviving cross-room agent always belongs to the person (`None`), stays visible in its own
/// Room's agent list with unchanged rights even when that Room's lead has stricter rights (Plan +
/// Required), persists across restart, and keeps running when that Room's lead is deleted
/// afterwards.
#[tokio::test]
async fn surviving_cross_room_agent_stays_visible_with_unchanged_rights_across_restart_and_survives_room_lead_deletion(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-visible-rights-survives-lead");
    let wt_a = home.join("wt-vis-a");
    let wt_z = home.join("wt-vis-z");
    std::fs::create_dir_all(&wt_a).unwrap();
    std::fs::create_dir_all(&wt_z).unwrap();
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");

    let (room_a, mut parent_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_a.to_string_lossy(),
            wt_a.to_string_lossy(),
        ))
        .unwrap();
    parent_p.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
    app.agents_mut().restore_agent(parent_p.clone());

    let (room_z, mut leader_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_z.to_string_lossy(),
            wt_z.to_string_lossy(),
        ))
        .unwrap();
    // Give Room Z's lead strictly lower rights (Plan + Required) than child_q (Normal + Yolo).
    leader_z.set_execution_mode_override(Some(crate::provider::AgentExecutionMode::Plan));
    leader_z.set_permission_level_override(Some(AgentPermissionLevel::Required));
    app.agents_mut().restore_agent(leader_z.clone());

    let mut child_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("visible-child-q")
                .with_parent(&parent_p),
        )
        .unwrap();
    child_q.set_execution_mode_override(Some(crate::provider::AgentExecutionMode::Build));
    child_q.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
    app.agents_mut().restore_agent(child_q.clone());

    let owner = room_z.owner_user_id().to_owned();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_a.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting Room A must succeed");

    let assert_visible_with_rights = |router: &CommandRouter, stage: &str| {
        let q = router
            .runtime_state
            .owned
            .agent_store
            .get_agent(child_q.id())
            .unwrap_or_else(|e| panic!("Q must stay alive ({stage}): {e}"));
        assert_eq!(
            q.parent_agent_id(),
            None,
            "Q must belong to the person ({stage})"
        );
        assert!(q.is_room_agent(), "Q must be a room agent ({stage})");
        let snap = router
            .runtime_state
            .owned
            .session_snapshot(room_z.id())
            .expect("Room Z snapshot");
        let visible = snap.clone().redacted_for_user(&owner);
        assert!(
            visible
                .agents()
                .iter()
                .any(|agent| agent.id() == child_q.id()),
            "Q must remain visible in Room Z's agent list ({stage}); agents={:?}",
            visible.agents().iter().map(|a| a.id()).collect::<Vec<_>>()
        );
        let room_agents = router
            .runtime_state
            .owned
            .agent_store
            .get_session_agents(room_z.id());
        let effective =
            crate::session::effective_agent_execution_config_in_tree(&snap, &q, &room_agents);
        assert_eq!(
            effective.permission_level,
            AgentPermissionLevel::Yolo,
            "Q must keep its Yolo permission unchanged ({stage})"
        );
        assert_eq!(
            effective.mode,
            crate::provider::AgentExecutionMode::Build,
            "Q must keep its Build mode unchanged ({stage})"
        );
    };

    assert_visible_with_rights(&router, "immediately after Room A deletion");

    // Reboot kernel and run orphan recovery: Q stays visible with unchanged rights.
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
    assert_visible_with_rights(&restarted_router, "after restart");

    // Delete Room Z's lead afterwards: Q must keep running with unchanged rights.
    dispatch_as_owner(
        &restarted_router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_z.id().to_string(),
            agent_id: leader_z.id().to_string(),
        }),
    )
    .await
    .expect("deleting Room Z's lead must succeed");
    assert!(restarted_router
        .runtime_state
        .owned
        .agent_store
        .get_agent(leader_z.id())
        .is_err());
    assert_visible_with_rights(&restarted_router, "after deleting Room Z's lead");
}

/// Deleting an agent (or Room) whose same-room helper has an open question held by that departing
/// agent must NEVER alert the owner ("Agent needs your action") and must NEVER wake a surviving
/// parent (such as an assistant in another Room) for a card that disappears in the same step.
#[tokio::test]
async fn deleting_agent_or_room_with_helper_open_question_raises_no_owner_alert_or_parent_wake() {
    let home = crate::test_support::TestTempDir::new("cross-room-no-false-alarm-departing-helper");
    let wt_a = home.join("wt-nfa-a");
    let wt_b = home.join("wt-nfa-b");
    let wt_c = home.join("wt-nfa-c");
    for wt in [&wt_a, &wt_b, &wt_c] {
        std::fs::create_dir_all(wt).unwrap();
    }
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");

    // Room A has assistant_a (Yolo), which spawned agent_b (Yolo) in Room B; agent_b has
    // same-room helper_b (Required) with an open question held by agent_b.
    let (room_a, mut assistant_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_a.to_string_lossy(),
            wt_a.to_string_lossy(),
        ))
        .unwrap();
    assistant_a.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
    app.agents_mut().restore_agent(assistant_a.clone());

    let (room_b, _bystander_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_b.to_string_lossy(),
            wt_b.to_string_lossy(),
        ))
        .unwrap();
    let mut agent_b = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_b.id(), "dev-stub")
                .with_alias("nfa-agent-b")
                .with_parent(&assistant_a),
        )
        .unwrap();
    agent_b.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
    app.agents_mut().restore_agent(agent_b.clone());
    let mut helper_b = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_b.id(), "dev-stub")
                .with_alias("nfa-helper-b")
                .with_parent(&agent_b),
        )
        .unwrap();
    helper_b.set_permission_level_override(Some(AgentPermissionLevel::Required));
    app.agents_mut().restore_agent(helper_b.clone());

    // Room C has root_c (Yolo) and same-room helper_c (Required) with an open question held by
    // root_c; we delete Room C as a whole.
    let (room_c, mut root_c) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_c.to_string_lossy(),
            wt_c.to_string_lossy(),
        ))
        .unwrap();
    root_c.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
    app.agents_mut().restore_agent(root_c.clone());
    let mut helper_c = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_c.id(), "dev-stub")
                .with_alias("nfa-helper-c")
                .with_parent(&root_c),
        )
        .unwrap();
    helper_c.set_permission_level_override(Some(AgentPermissionLevel::Required));
    app.agents_mut().restore_agent(helper_c.clone());

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    {
        let mut locked = router.app.lock().await;
        for (room_id, agent_id) in [
            (room_a.id(), assistant_a.id()),
            (room_b.id(), agent_b.id()),
            (room_c.id(), root_c.id()),
        ] {
            let _ = launch_test_provider(
                &mut locked,
                room_id,
                agent_id,
                "dev-stub",
                "dev-stub",
                "room-model",
            );
        }
    }

    let owner = room_b.owner_user_id().to_owned();
    let grant_b = router
        .runtime_state
        .insert_access_grant_for_test(room_b.id());
    let grant_c = router
        .runtime_state
        .insert_access_grant_for_test(room_c.id());
    let kernel_id = router
        .runtime_state
        .owned
        .config_projection
        .snapshot()
        .daemon_id;
    router
        .runtime_state
        .subscribe_outside_part(
            &grant_b,
            true,
            vec![crate::local::EventTarget {
                kernel: kernel_id.clone(),
                session_id: room_b.id().to_string(),
                agent_id: Some(helper_b.id().to_string()),
            }],
        )
        .unwrap();
    router
        .runtime_state
        .subscribe_outside_part(
            &grant_c,
            true,
            vec![crate::local::EventTarget {
                kernel: kernel_id,
                session_id: room_c.id().to_string(),
                agent_id: Some(helper_c.id().to_string()),
            }],
        )
        .unwrap();
    let source_b =
        crate::runtime::state::owner_action_notifications::owner_action_source(&room_b).source_id;
    let source_c =
        crate::runtime::state::owner_action_notifications::owner_action_source(&room_c).source_id;
    router
        .runtime_state
        .followable_notification_sources(&owner)
        .unwrap();
    router
        .runtime_state
        .follow_notification_sources(&grant_b, &owner, &[source_b])
        .unwrap();
    router
        .runtime_state
        .follow_notification_sources(&grant_c, &owner, &[source_c])
        .unwrap();

    let arm_question = |room_id: &str, helper_id: &str, prompt_id: &str, card_id: &str| {
        record_working_task(&router, &owner, room_id, helper_id, prompt_id);
        let task = router
            .runtime_state
            .owned
            .durable_state_store
            .agent_turn_task(room_id, helper_id, prompt_id)
            .unwrap()
            .expect("helper working task");
        let question = RuntimeInteraction::new(
            card_id,
            helper_id,
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Info,
            Some("Helper question".to_string()),
            "Should I continue?",
            vec![RuntimeInteractionChoice::new(
                "yes",
                "Yes",
                "yes",
                Some(RuntimeInteractionChoiceStyle::Primary),
            )],
            None,
            None,
            None,
        )
        .with_question_reply(crate::session::RuntimeInteractionCustomChoice::new(
            "text",
            "Answer",
            None,
            Some(1),
            Some(2000),
        ));
        router
            .runtime_state
            .arm_interaction_wake_for_task(&task, question)
            .expect("arming helper question");
    };

    let card_b = "card-departing-helper-b";
    let card_c = "card-departing-helper-c";
    arm_question(room_b.id(), helper_b.id(), "prompt-nfa-b", card_b);
    arm_question(room_c.id(), helper_c.id(), "prompt-nfa-c", card_c);
    assert!(router
        .runtime_state
        .owned
        .decisions_held_by(agent_b.id())
        .contains(&card_b.to_string()));
    assert!(router
        .runtime_state
        .owned
        .decisions_held_by(root_c.id())
        .contains(&card_c.to_string()));

    // 1. Delete agent_b (single-agent delete): agent_b and helper_b end together; neither the
    //    person nor surviving parent assistant_a gets an alert or child_decision wake for card_b.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_b.id().to_string(),
            agent_id: agent_b.id().to_string(),
        }),
    )
    .await
    .expect("deleting agent_b must succeed");

    // 2. Delete Room C as a whole: root_c and helper_c end together; no owner alert for card_c.
    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: room_c.id().to_string(),
            workspace_id: None,
        }),
    )
    .await
    .expect("deleting Room C must succeed");

    router.runtime_state.owned.route_workflow_notifications();
    for (grant, card_id, label) in [
        (&grant_b, card_b, "single-agent delete"),
        (&grant_c, card_c, "Room delete"),
    ] {
        let alerts = router
            .runtime_state
            .outside_store()
            .outside_list(grant, Some(0), 100)
            .unwrap()
            .unwrap()
            .events
            .into_iter()
            .filter_map(|event| match event.value {
                crate::local::OutsideEventValue::Notification { output, .. } => {
                    serde_json::from_str::<serde_json::Value>(output.message()).ok()
                }
                _ => None,
            })
            .filter(|payload| {
                payload.get("interaction_id").and_then(|v| v.as_str()) == Some(card_id)
            })
            .count();
        assert_eq!(
            alerts, 0,
            "{label} must NOT emit an owner alert for departing helper's card {card_id}"
        );
    }

    let assistant_inbox = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_inbox(room_a.id(), assistant_a.id(), 0)
        .unwrap();
    assert!(
        !assistant_inbox.iter().any(|ev| {
            ev.kind == "child_decision"
                && ev.payload["interaction_id"].as_str() == Some(card_b)
        }),
        "surviving parent assistant_a must NOT receive a child_decision wake for departing helper's card; inbox={assistant_inbox:?}"
    );
}

/// When deleting a remote-execution agent whose worker machine does not answer, NOTHING is changed
/// (same-room helper, cross-room child, open decision card, and `created_peers` link all stay
/// intact, even across an orphan sweep), the deletion fails as a whole, and repeating deletion
/// once the machine can clean up succeeds cleanly.
#[tokio::test]
async fn failed_remote_worker_agent_delete_leaves_children_cards_and_links_unchanged_and_retries_cleanly(
) {
    let home = crate::test_support::TestTempDir::new("cross-room-silent-worker-delete");
    let wt_a = home.join("wt-sw-a");
    let wt_z = home.join("wt-sw-z");
    std::fs::create_dir_all(&wt_a).unwrap();
    std::fs::create_dir_all(&wt_z).unwrap();
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");

    let (room_a, mut remote_p) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_a.to_string_lossy(),
            wt_a.to_string_lossy(),
        ))
        .unwrap();
    remote_p.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
    remote_p.set_remote_execution(Some(crate::agent::RemoteAgentBinding {
        worker_kernel_id: "silent-worker-kernel".to_string(),
        worker_machine_id: "silent-machine".to_string(),
        execution_lease_id: "lease-silent-1".to_string(),
        leased_agent_id: "leased-silent-1".to_string(),
        active_worker_provider_run_id: None,
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: None,
        worker_worktree_id: None,
    }));
    app.agents_mut().restore_agent(remote_p.clone());

    let same_h = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_a.id(), "dev-stub")
                .with_alias("sw-same-helper")
                .with_parent(&remote_p),
        )
        .unwrap();

    let (room_z, _leader_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            wt_z.to_string_lossy(),
            wt_z.to_string_lossy(),
        ))
        .unwrap();
    let mut cross_q = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(room_z.id(), "dev-stub")
                .with_alias("sw-cross-q")
                .with_parent(&remote_p),
        )
        .unwrap();
    cross_q.set_permission_level_override(Some(AgentPermissionLevel::Required));
    app.agents_mut().restore_agent(cross_q.clone());

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let peer_link = crate::durable_state::agent_lifecycle::created_peers::CreatedPeer {
        creator_room: room_a.id().to_string(),
        creator_agent: remote_p.id().to_string(),
        kernel: "kernel-silent-peer".to_string(),
        peer: "agent-silent-peer".to_string(),
        created_at_ms: 0,
    };
    router
        .runtime_state
        .record_created_peer(peer_link.clone())
        .expect("recording created_peer link must succeed");

    let owner = room_z.owner_user_id().to_owned();
    record_working_task(&router, &owner, room_z.id(), cross_q.id(), "prompt-sw-q");
    let task_q = router
        .runtime_state
        .owned
        .durable_state_store
        .agent_turn_task(room_z.id(), cross_q.id(), "prompt-sw-q")
        .unwrap()
        .expect("working task for Q");
    let card_id = "card-silent-worker-q";
    let question = RuntimeInteraction::new(
        card_id,
        cross_q.id(),
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Info,
        Some("Need approval".to_string()),
        "Proceed with remote parent?",
        vec![RuntimeInteractionChoice::new(
            "ok",
            "OK",
            "ok",
            Some(RuntimeInteractionChoiceStyle::Primary),
        )],
        None,
        None,
        None,
    )
    .with_question_reply(crate::session::RuntimeInteractionCustomChoice::new(
        "text",
        "Answer",
        None,
        Some(1),
        Some(2000),
    ));
    router
        .runtime_state
        .arm_interaction_wake_for_task(&task_q, question)
        .expect("arming Q's card");
    assert!(router
        .runtime_state
        .owned
        .decisions_held_by(remote_p.id())
        .contains(&card_id.to_string()));

    // 1. Delete while worker machine is unreachable: must fail as a whole.
    let err = dispatch_as_owner(
        &router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_a.id().to_string(),
            agent_id: remote_p.id().to_string(),
        }),
    )
    .await
    .expect_err("deleting remote agent whose worker does not answer must fail");
    assert!(
        matches!(err, DaemonError::AgentWorkerCleanup { .. }),
        "expected AgentWorkerCleanup error, got: {err:?}"
    );

    // Sweep must also leave everything untouched (no stale deleting mark).
    assert_eq!(router.runtime_state.end_orphaned_sub_agents().await, 0);

    // Assert NOTHING changed: remote_p, same_h, cross_q's parent, held card, and created_peer link.
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(remote_p.id())
        .is_ok());
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(same_h.id())
        .is_ok());
    let q_unchanged = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(cross_q.id())
        .expect("Q must stay intact");
    assert_eq!(q_unchanged.parent_agent_id(), Some(remote_p.id()));
    assert_eq!(q_unchanged.parent_room_id(), Some(room_a.id()));
    assert!(
        router
            .runtime_state
            .owned
            .decisions_held_by(remote_p.id())
            .contains(&card_id.to_string()),
        "open card must remain held by remote_p after failed deletion"
    );
    assert!(
        router
            .runtime_state
            .owned
            .durable_state_store
            .created_peers()
            .unwrap()
            .iter()
            .any(|link| link.creator_agent == remote_p.id() && link.peer == peer_link.peer),
        "created_peers link must remain intact after failed deletion"
    );

    // 2. Once the worker binding is cleared (cleanable), repeating deletion succeeds cleanly.
    let mut local_p = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(remote_p.id())
        .unwrap();
    local_p.set_remote_execution(None);
    router
        .runtime_state
        .owned
        .agent_store
        .restore_agent(local_p);

    dispatch_as_owner(
        &router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room_a.id().to_string(),
            agent_id: remote_p.id().to_string(),
        }),
    )
    .await
    .expect("repeating deletion once cleanable must succeed");

    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(remote_p.id())
        .is_err());
    assert!(router
        .runtime_state
        .owned
        .agent_store
        .get_agent(same_h.id())
        .is_err());
    let q_after_retry = router
        .runtime_state
        .owned
        .agent_store
        .get_agent(cross_q.id())
        .expect("cross-room Q must survive retry deletion");
    assert_eq!(q_after_retry.parent_agent_id(), None);
    assert!(q_after_retry.is_room_agent());
    assert!(
        !held_cards(&router, room_z.id()).contains(card_id),
        "Q's open card must now belong to the person after retry deletion"
    );
    assert!(
        router
            .runtime_state
            .owned
            .durable_state_store
            .created_peers()
            .unwrap()
            .iter()
            .all(|link| link.creator_agent != remote_p.id()),
        "created_peers link must be released after retry deletion"
    );
}

/// Legacy `agent.subtree_deleting` marks written by older active-Room deletion
/// (`deleted_parent_room_id`, no `session_id`) or marks whose `session_id` names a different Room
/// must never cause `end_orphaned_sub_agents` to end an agent living in another Room.
#[tokio::test]
async fn end_orphaned_sub_agents_ignores_legacy_cross_room_deleting_mark() {
    let home = crate::test_support::TestTempDir::new("cross-room-legacy-deleting-mark");
    let config = test_config_in(&home);
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");

    let (room_z, survivor_z) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("ws-legacy-z", "wt-legacy-z"))
        .unwrap();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    router
        .runtime_state
        .owned
        .durable_state_store
        .append_event(
            crate::durable_state::agent_subtree_deletion::AGENT_SUBTREE_DELETING,
            Some(survivor_z.id().to_string()),
            serde_json::json!({
                "deleted_parent_room_id": "room-deleted-earlier",
                "deleted_room_agent_ids": ["agent-deleted-earlier"],
                "agent_ids": [survivor_z.id()],
            }),
        )
        .unwrap();
    router
        .runtime_state
        .owned
        .durable_state_store
        .append_event(
            crate::durable_state::agent_subtree_deletion::AGENT_SUBTREE_DELETING,
            Some(survivor_z.id().to_string()),
            serde_json::json!({
                "session_id": "room-other-session",
                "agent_ids": [survivor_z.id()],
            }),
        )
        .unwrap();

    assert_eq!(router.runtime_state.end_orphaned_sub_agents().await, 0);
    assert!(
        router
            .runtime_state
            .owned
            .agent_store
            .get_agent(survivor_z.id())
            .is_ok(),
        "survivor in Room {} must never be ended by a mark for another Room",
        room_z.id()
    );
}
