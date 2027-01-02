use crate::durable_state::agent_lifecycle::{AgentWake, Operation};
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionCustomChoice,
    RuntimeInteractionKind, RuntimeInteractionLevel,
};

/// Row 1382: client-facing `SessionState.session.agent_wakes` omits `owner_wait` wakes whose
/// confirmation card is active in the session (preventing Cloud `agentBanners` from rendering
/// a duplicate `"Waiting ..."` row under the card), while preserving unrelated wakes and
/// keeping the durable wake intact in `durable_state_store`.
#[tokio::test]
async fn session_snapshot_omits_active_card_owner_wait_from_client_wakes() {
    let state = crate::test_support::allocation::runtime_with_rooms(1);
    let room = state.owned.session_store.list_all_sessions().pop().unwrap();
    let agent = state
        .owned
        .agent_store
        .get_session_agents(room.id())
        .pop()
        .unwrap();
    let now = crate::session::unix_epoch_ms();
    let task = match state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: room.owner_user_id().into(),
            room: room.id().into(),
            agent: agent.id().into(),
            prompt: "p1".into(),
            run: None,
            now,
        })
        .unwrap()
    {
        crate::durable_state::agent_lifecycle::Outcome::Task(task) => task,
        other => panic!("expected task, got {other:?}"),
    };

    let card_id = "app-confirm-mail-session-1";
    let card = RuntimeInteraction::new(
        card_id,
        agent.id(),
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Warning,
        Some("Send email to alice@example.com?".into()),
        "To: alice@example.com",
        vec![RuntimeInteractionChoice::new(
            "confirm", "Send", "confirm", None,
        )],
        None,
        Some(300),
        Some("cancel".into()),
    );
    let (tx, _rx) = tokio::sync::oneshot::channel();
    state
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("app_view_confirmation"),
                card,
            ),
            room.id(),
            tx,
            None,
            None,
            None,
        )
        .expect("register active confirmation card");

    let mut owner_wake = AgentWake {
        id: "wake-card-session-1".into(),
        task_id: task.task_id.clone(),
        room_id: room.id().to_owned(),
        agent_id: agent.id().to_owned(),
        registration_id: "completion-wake-card-session-1".into(),
        kind: "owner_wait".into(),
        label: "Send email to alice@example.com?: waiting for the person".into(),
        state: "starting".into(),
        created_at_ms: now,
        verified_at_ms: Some(now),
        next_due_ms: None,
        interval_ms: None,
        command: vec![],
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
        detail: serde_json::json!({ "interaction_id": card_id }),
        summary: String::new(),
    };
    owner_wake.state = "starting".into();
    let timer_wake = AgentWake {
        id: "wake-timer-session-1".into(),
        task_id: task.task_id.clone(),
        room_id: room.id().to_owned(),
        agent_id: agent.id().to_owned(),
        registration_id: "completion-wake-timer-session-1".into(),
        kind: "timer".into(),
        label: "check status".into(),
        state: "scheduled".into(),
        created_at_ms: now,
        verified_at_ms: Some(now),
        next_due_ms: Some(now + 60_000),
        interval_ms: None,
        command: vec![],
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
        detail: serde_json::json!({}),
        summary: String::new(),
    };
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(owner_wake),
        })
        .unwrap();
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(timer_wake),
        })
        .unwrap();

    let snapshot = state
        .owned
        .session_snapshot_without_projection_update(room.id())
        .expect("build session snapshot");
    assert!(
        snapshot
            .agent_wakes()
            .iter()
            .all(|w| w.id != "wake-card-session-1"),
        "active-card owner_wait wake must not leak into client-facing session.agent_wakes: {:?}",
        snapshot.agent_wakes()
    );
    assert!(
        snapshot
            .agent_wakes()
            .iter()
            .any(|w| w.id == "wake-timer-session-1"),
        "ordinary timer wakes must remain in client-facing session.agent_wakes"
    );
    // Durable state retains the owner_wait wake for lifecycle / cancellation.
    assert!(
        state
            .owned
            .durable_state_store
            .agent_wakes(Some(room.id()), Some(agent.id()))
            .unwrap()
            .iter()
            .any(|w| w.id == "wake-card-session-1"),
        "durable store must still hold the owner_wait wake"
    );
}

#[tokio::test]
async fn active_card_outliving_turn_keeps_agent_waiting_and_not_unread_after_omitting_card_wake() {
    use crate::durable_state::agent_lifecycle::{AgentWake, ExecutionState, Operation};
    use crate::session::{
        RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
        RuntimeInteractionLevel,
    };

    let state = crate::test_support::allocation::runtime_with_rooms(1);
    let room = state.owned.session_store.list_all_sessions().pop().unwrap();
    let agent = state
        .owned
        .agent_store
        .get_session_agents(room.id())
        .pop()
        .unwrap();
    let owner = room.owner_user_id().to_owned();

    let now = crate::session::unix_epoch_ms();
    let outcome = state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            room: room.id().to_owned(),
            owner: owner.clone(),
            agent: agent.id().to_owned(),
            prompt: "prompt-outlive-1".into(),
            run: Some("run-outlive-1".into()),
            now,
        })
        .expect("begin task");
    let crate::durable_state::agent_lifecycle::Outcome::Task(task) = outcome else {
        panic!("expected task");
    };

    let card_id = "app-confirm-outlive-1";
    let card = RuntimeInteraction::new(
        card_id,
        agent.id(),
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Warning,
        Some("Send email to alice@example.com?".into()),
        "To: alice@example.com",
        vec![RuntimeInteractionChoice::new(
            "confirm", "Send", "confirm", None,
        )],
        None,
        Some(300),
        Some("cancel".into()),
    );
    let (tx, _rx) = tokio::sync::oneshot::channel();
    state
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("app_view_confirmation"),
                card,
            ),
            room.id(),
            tx,
            None,
            None,
            None,
        )
        .expect("register active confirmation card");

    let owner_wake = AgentWake {
        id: "wake-card-outlive-1".into(),
        task_id: task.task_id.clone(),
        room_id: room.id().to_owned(),
        agent_id: agent.id().to_owned(),
        registration_id: "completion-wake-card-outlive-1".into(),
        kind: "owner_wait".into(),
        label: "Send email to alice@example.com?: waiting for the person".into(),
        state: "starting".into(),
        created_at_ms: now,
        verified_at_ms: Some(now),
        next_due_ms: None,
        interval_ms: None,
        command: vec![],
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
        detail: serde_json::json!({ "interaction_id": card_id }),
        summary: String::new(),
    };
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(owner_wake),
        })
        .unwrap();
    // End the turn while the card and its owner_wait obligation outlive it (Row 1216).
    let finished = state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: room.id().to_owned(),
            agent: agent.id().to_owned(),
            prompt: task.prompt_id.clone(),
            run: "run-outlive-1".into(),
            has_answer: true,
            cancelled: false,
            now: now + 10,
        })
        .expect("turn ended with outliving card");
    let crate::durable_state::agent_lifecycle::Outcome::Settled {
        task: done_task, ..
    } = finished
    else {
        panic!("expected settled task");
    };
    assert_eq!(done_task.state, ExecutionState::Done);
    assert!(done_task.wait.is_none());

    state
        .owned
        .session_store
        .note_agent_output_sequence(room.id(), agent.id(), 42)
        .expect("note output sequence");

    let snapshot = state
        .owned
        .session_snapshot_without_projection_update(room.id())
        .expect("build session snapshot");
    assert!(
        snapshot.agent_wakes().is_empty(),
        "active-card owner_wait wake must stay omitted from client-facing agent_wakes: {:?}",
        snapshot.agent_wakes()
    );
    assert!(
        snapshot.agent_is_waiting(agent.id()),
        "agent with an active card outliving its turn must still report waiting=true"
    );
    assert!(
        !snapshot.agent_has_unread_output(&owner, agent.id()),
        "agent waiting on an active card must not report unread_idle_output=true"
    );
}

#[tokio::test]
async fn row2995_running_helper_wait_matches_across_session_state_assistants_and_room_list() {
    use crate::agent::{AgentInstance, AgentRef, GridPosition};
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome, Registration};
    use crate::local::AssistantActivity;
    use crate::runtime::projection::AgentRuntimeStatus;
    use crate::runtime::room_list_activity::{
        room_list_agent_activity_summary, room_list_session_activity_summary,
    };
    use crate::session::{
        PromptQueueItem, PromptStatus, RuntimeInteraction, RuntimeInteractionChoice,
        RuntimeInteractionKind, RuntimeInteractionLevel, SessionAssistant,
    };

    let state = crate::test_support::allocation::runtime_with_rooms(1);
    let mut room = state.owned.session_store.list_all_sessions().pop().unwrap();
    let now = crate::session::unix_epoch_ms();
    room.set_assistant(Some(SessionAssistant::new("Juniper".to_owned())));
    state.owned.session_store.restore_session(room.clone());

    let juniper = state
        .owned
        .agent_store
        .get_session_agents(room.id())
        .pop()
        .unwrap();
    let owner = room.owner_user_id().to_owned();

    let mut fern = AgentInstance::new(
        "agent-fern",
        "ref-fern",
        room.id(),
        Some("Fern".into()),
        "codex",
        None,
        None,
        None,
        GridPosition::new(0, 1, 1, 1),
    );
    fern.set_parent_agent(Some(AgentRef::local(juniper.id())));
    state.owned.agent_store.write().restore_agent(fern.clone());

    // Helper Fern starts a turn and asks a Question card displayed in Juniper's pane.
    let Outcome::Task(fern_task) = state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            room: room.id().to_owned(),
            owner: owner.clone(),
            agent: fern.id().to_owned(),
            prompt: "prompt-fern-1".into(),
            run: Some("run-fern-1".into()),
            now,
        })
        .expect("begin fern task")
    else {
        panic!("expected fern task");
    };
    assert_eq!(fern_task.state, ExecutionState::Working);

    let card = RuntimeInteraction::new(
        "card-fern-orchard",
        fern.id(),
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Info,
        Some("Orchard".into()),
        "Which fruit grows here?",
        vec![RuntimeInteractionChoice::new("pear", "Pear", "pear", None)],
        Some(RuntimeInteractionCustomChoice::new(
            "other", "Other", None, None, None,
        )),
        Some(300),
        None,
    )
    .with_card_type("Question")
    .shown_in(Some(juniper.id().to_owned()));
    let (tx, _rx) = tokio::sync::oneshot::channel();
    state
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("Question"),
                card,
            ),
            room.id(),
            tx,
            None,
            None,
            None,
        )
        .expect("register fern question card");

    // Helper closure checking GetSessionState, Assistants.list, and RoomList together.
    let assert_all_three = |expected_working: bool, expected_waiting: bool, label: &str| {
        let snapshot = state
            .owned
            .session_snapshot_without_projection_update(room.id())
            .expect("build session snapshot");
        let activity = state.agent_activity_for_session(&snapshot);
        let juniper_session = activity
            .get(juniper.id())
            .expect("juniper in GetSessionState");
        assert_eq!(
            juniper_session.status == AgentRuntimeStatus::Working,
            expected_working,
            "{label}: GetSessionState working mismatch"
        );
        assert_eq!(
            juniper_session.waiting, expected_waiting,
            "{label}: GetSessionState waiting mismatch"
        );

        let assistants = state.list_assistants(&owner);
        let expected_assistant = if expected_working {
            AssistantActivity::Working
        } else if expected_waiting {
            AssistantActivity::Waiting
        } else {
            AssistantActivity::Idle
        };
        assert_eq!(
            assistants[0].activity, expected_assistant,
            "{label}: Assistants.list mismatch"
        );

        let room_agent = room_list_agent_activity_summary(&snapshot, &juniper, &owner);
        assert_eq!(
            room_agent.working, expected_working,
            "{label}: RoomList agent working mismatch"
        );
        assert_eq!(
            room_agent.waiting, expected_waiting,
            "{label}: RoomList agent waiting mismatch"
        );
        let room_summary = room_list_session_activity_summary(&snapshot, &owner);
        assert_eq!(
            room_summary.working_agent_count,
            usize::from(expected_working),
            "{label}: RoomList working_agent_count mismatch"
        );
        assert_eq!(
            room_summary.waiting_agent_count,
            usize::from(expected_waiting),
            "{label}: RoomList waiting_agent_count mismatch"
        );
    };

    // 1. Idle Assistant with running helper (asking a question) -> Waiting in all three places.
    assert_all_three(false, true, "idle assistant with running helper");

    // 2. Assistant Working while helper runs and asks -> Working (not Waiting) in all three places.
    let stored_room = state.owned.session_store.get_session(room.id()).unwrap();
    assert!(state.owned.prompt_state_owner.sync_external_active_prompt(
        &stored_room,
        juniper.id(),
        Some(
            PromptQueueItem::new(
                "prompt-juniper-active",
                "att-1",
                juniper.id(),
                "Still working",
                PromptStatus::Running,
            )
            .with_prompt_origin(crate::session::PromptOrigin::External),
        ),
    ));
    assert_all_three(true, false, "working assistant with helper asking");

    // Return Juniper to idle.
    let stored_room = state.owned.session_store.get_session(room.id()).unwrap();
    assert!(state.owned.prompt_state_owner.sync_external_active_prompt(
        &stored_room,
        juniper.id(),
        None,
    ));
    assert_all_three(false, true, "assistant back to idle while helper runs");

    // 3. Parent's wait on Fern is cancelled -> Idle in all three places even while Fern still runs.
    let Outcome::Task(parent_task) = state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            room: room.id().to_owned(),
            owner: owner.clone(),
            agent: juniper.id().to_owned(),
            prompt: "prompt-juniper-wait".into(),
            run: Some("run-juniper-wait".into()),
            now: now + 1,
        })
        .expect("begin parent task")
    else {
        panic!("expected parent task");
    };
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: owner.clone(),
            room: room.id().to_owned(),
            agent: juniper.id().to_owned(),
            prompt: parent_task.prompt_id.clone(),
            run: Some("run-juniper-wait".into()),
            id: "ob-delegate-fern".into(),
            kind: "delegate".into(),
            resource: Some(fern.id().to_owned()),
            now: now + 1,
        })
        .expect("register delegate obligation");
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::DispatchReceipt {
            id: "ob-delegate-fern".into(),
            accepted: true,
            resource: Some(fern.id().to_owned()),
        })
        .expect("accept delegate obligation");
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::BindDelegate {
            parent_task: parent_task.task_id.clone(),
            child_task: fern_task.task_id.clone(),
        })
        .expect("bind delegate");
    let reg_id = "reg-fern-1".to_string();
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Subscribe {
            task: parent_task.task_id.clone(),
            prompt: parent_task.prompt_id.clone(),
            registration: Registration {
                id: reg_id.clone(),
                task_id: parent_task.task_id.clone(),
                source_id: fern_task.task_id.clone(),
                source_cursor: 0,
                live: true,
                peer: false,
                obligation_id: Some("ob-delegate-fern".into()),
            },
        })
        .expect("subscribe to fern");
    let wait_started = now + 2;
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Yield {
            task: parent_task.task_id.clone(),
            prompt: parent_task.prompt_id.clone(),
            registrations: vec![reg_id],
            cursor: 0,
            deadline: None,
            reason: "Waiting for Fern".into(),
            now: wait_started,
        })
        .expect("yield on fern");
    let Outcome::Settled {
        task: waiting_parent_task,
        ..
    } = state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: room.id().to_owned(),
            agent: juniper.id().to_owned(),
            prompt: parent_task.prompt_id.clone(),
            run: "run-juniper-wait".into(),
            has_answer: false,
            cancelled: false,
            now: wait_started,
        })
        .expect("settle parent yield into waiting")
    else {
        panic!("expected settled parent task");
    };
    let actual_wait_started = waiting_parent_task
        .wait
        .as_ref()
        .expect("parent task should be waiting after settle")
        .started_at_ms;
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::CancelOwnerWait {
            task: parent_task.task_id.clone(),
            room: room.id().to_owned(),
            owner: owner.clone(),
            started_at_ms: actual_wait_started,
        })
        .expect("cancel owner wait");
    assert_all_three(false, false, "wait cancelled while helper still runs");

    // 4. A second uncancelled helper runs -> Waiting; once it ends -> Idle in all three places.
    let mut fern2 = AgentInstance::new(
        "agent-fern-2",
        "ref-fern-2",
        room.id(),
        Some("Fern 2".into()),
        "codex",
        None,
        None,
        None,
        GridPosition::new(0, 2, 1, 1),
    );
    fern2.set_parent_agent(Some(AgentRef::local(juniper.id())));
    state.owned.agent_store.write().restore_agent(fern2.clone());
    let Outcome::Task(fern2_task) = state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            room: room.id().to_owned(),
            owner: owner.clone(),
            agent: fern2.id().to_owned(),
            prompt: "prompt-fern2-1".into(),
            run: Some("run-fern2-1".into()),
            now: now + 5,
        })
        .expect("begin fern2 task")
    else {
        panic!("expected fern2 task");
    };
    assert_all_three(false, true, "second uncancelled helper running");

    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: room.id().to_owned(),
            agent: fern2.id().to_owned(),
            prompt: fern2_task.prompt_id.clone(),
            run: "run-fern2-1".into(),
            has_answer: true,
            cancelled: false,
            now: now + 10,
        })
        .expect("settle fern2 task");
    assert_all_three(false, false, "helper ended -> idle everywhere");
}

#[tokio::test]
async fn row2995_room_list_and_assistants_add_zero_db_reads_per_row_at_600_agents() {
    use crate::agent::{AgentInstance, AgentRef, GridPosition};
    use crate::durable_state::agent_lifecycle::Operation;
    use crate::durable_state::DurableKernelStateStore;
    use crate::runtime::room_list_projection::{
        build_room_list_snapshot_from_shared, RoomListCaller,
    };

    // 200 rooms * 3 agents each (1 root + 1 same-room helper + 1 plain agent) = 600 agents.
    let state = crate::test_support::allocation::runtime_with_rooms(200);
    let rooms = state.owned.session_store.list_all_sessions();
    assert_eq!(rooms.len(), 200);
    let now = crate::session::unix_epoch_ms();

    let mut plain_room_id = String::new();
    let mut helper_room_id = String::new();
    let mut shared_snapshots = Vec::with_capacity(rooms.len());
    let mut total_agents = 0usize;

    for (idx, room) in rooms.iter().enumerate() {
        let root = state
            .owned
            .agent_store
            .get_session_agents(room.id())
            .pop()
            .unwrap();
        let plain = AgentInstance::new(
            format!("agent-plain-{idx}"),
            format!("ref-plain-{idx}"),
            room.id(),
            Some(format!("Plain {idx}")),
            "codex",
            None,
            None,
            None,
            GridPosition::new(0, 1, 1, 1),
        );
        state.owned.agent_store.write().restore_agent(plain);
        if idx < 100 {
            let mut helper = AgentInstance::new(
                format!("agent-helper-{idx}"),
                format!("ref-helper-{idx}"),
                room.id(),
                Some(format!("Helper {idx}")),
                "codex",
                None,
                None,
                None,
                GridPosition::new(0, 2, 1, 1),
            );
            helper.set_parent_agent(Some(AgentRef::local(root.id())));
            state
                .owned
                .agent_store
                .write()
                .restore_agent(helper.clone());
            if idx < 50 {
                state
                    .owned
                    .durable_state_store
                    .agent_lifecycle(Operation::Begin {
                        room: room.id().to_owned(),
                        owner: room.owner_user_id().to_owned(),
                        agent: helper.id().to_owned(),
                        prompt: format!("prompt-helper-{idx}"),
                        run: Some(format!("run-helper-{idx}")),
                        now,
                    })
                    .expect("begin helper task");
                if helper_room_id.is_empty() {
                    helper_room_id = room.id().to_owned();
                }
            }
        } else {
            let extra = AgentInstance::new(
                format!("agent-extra-{idx}"),
                format!("ref-extra-{idx}"),
                room.id(),
                Some(format!("Extra {idx}")),
                "codex",
                None,
                None,
                None,
                GridPosition::new(0, 2, 1, 1),
            );
            state.owned.agent_store.write().restore_agent(extra);
            if plain_room_id.is_empty() {
                plain_room_id = room.id().to_owned();
            }
        }
        let snapshot = state
            .owned
            .session_snapshot_without_projection_update(room.id())
            .expect("snapshot room");
        total_agents += snapshot.agents().len();
        shared_snapshots.push(std::sync::Arc::new(snapshot));
    }
    assert_eq!(total_agents, 600, "fixture must hold 600 agents");

    // 1. RoomList across all 600 agents performs ZERO SQLite reads.
    let caller = RoomListCaller::new(
        crate::session::DEFAULT_LOCAL_USER_ID,
        &state.owned.config_projection,
    );
    let reads_before_list = DurableKernelStateStore::lock_read_count();
    let list_snapshot = build_room_list_snapshot_from_shared(
        &shared_snapshots,
        &state.owned.metaagent_events,
        Vec::new(),
        false,
        None,
        crate::local::RelayStatus {
            local_daemon_protocol_version: crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            runtime_process_identity: None,
            capabilities: Vec::new(),
            configured: false,
            connected: false,
            relay_url: None,
            registration_refused: None,
            relay_token_configured: false,
            daemon_id: "daemon".to_string(),
            machine_id: "machine".to_string(),
            machine_alias: None,
            os_machine_name: None,
            machine_name_chosen: false,
        },
        Vec::new(),
        Vec::new(),
        Vec::new(),
        now,
        &caller,
    )
    .expect("build 600-agent room list snapshot");
    let reads_after_list = DurableKernelStateStore::lock_read_count();
    assert_eq!(
        reads_after_list - reads_before_list,
        0,
        "RoomList over 600 agents must perform zero DB reads"
    );
    let waiting_roots = list_snapshot
        .sessions
        .iter()
        .map(|s| s.activity.waiting_agent_count)
        .sum::<usize>();
    assert_eq!(
        waiting_roots, 50,
        "all 50 parents with running helpers must project as Waiting in RoomList"
    );

    // 2. Building a snapshot for a room WITH a running same-room helper performs the EXACT same
    // number of DB reads as a room WITHOUT helpers (zero added DB queries per row).
    let before_plain = DurableKernelStateStore::lock_read_count();
    let _ = state
        .owned
        .session_snapshot_without_projection_update(&plain_room_id)
        .expect("plain room snapshot");
    let plain_reads = DurableKernelStateStore::lock_read_count() - before_plain;

    let before_helper = DurableKernelStateStore::lock_read_count();
    let helper_snapshot = state
        .owned
        .session_snapshot_without_projection_update(&helper_room_id)
        .expect("helper room snapshot");
    let helper_reads = DurableKernelStateStore::lock_read_count() - before_helper;

    assert_eq!(
        helper_reads, plain_reads,
        "room with running same-room helper must add zero extra DB reads ({helper_reads} vs {plain_reads})"
    );
    assert!(
        !helper_snapshot.agents_waiting_on_children().is_empty(),
        "helper room snapshot must record the waiting parent"
    );
}

#[tokio::test]
async fn row2995_cross_room_child_transition_refreshes_child_room_before_parent_room() {
    use crate::agent::{AgentInstance, AgentRef, GridPosition};
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};

    let state = crate::test_support::allocation::runtime_with_rooms(2);
    let mut rooms = state.owned.session_store.list_all_sessions();
    rooms.sort_by(|a, b| a.id().cmp(b.id()));
    let parent_room = rooms[0].clone();
    let child_room = rooms[1].clone();
    assert!(
        parent_room.id() < child_room.id(),
        "parent room id must sort before child room id to exercise refresh ordering"
    );

    let parent = state
        .owned
        .agent_store
        .get_session_agents(parent_room.id())
        .pop()
        .unwrap();
    let mut child = AgentInstance::new(
        "agent-cross-child",
        "ref-cross-child",
        child_room.id(),
        Some("CrossChild".into()),
        "codex",
        None,
        None,
        None,
        GridPosition::new(0, 1, 1, 1),
    );
    child.set_parent_agent(Some(AgentRef::local(parent.id())));
    state.owned.agent_store.write().restore_agent(child.clone());

    // Prime both projections in idle state.
    let _ = state.owned.session_snapshot(child_room.id()).unwrap();
    let _ = state.owned.session_snapshot(parent_room.id()).unwrap();
    assert!(!state
        .owned
        .session_projection
        .get(parent_room.id())
        .unwrap()
        .agent_is_waiting(parent.id()));

    // Start cross-room child task and publish via publish_task_change(child_room):
    // child_room refreshes first, then parent_room sees the running child.
    let now = crate::session::unix_epoch_ms();
    let Outcome::Task(child_task) = state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            room: child_room.id().to_owned(),
            owner: child_room.owner_user_id().to_owned(),
            agent: child.id().to_owned(),
            prompt: "prompt-cross-1".into(),
            run: Some("run-cross-1".into()),
            now,
        })
        .expect("begin cross-room child task")
    else {
        panic!("expected child task");
    };
    state.publish_task_change(child_room.id());
    assert!(
        state
            .owned
            .session_projection
            .get(parent_room.id())
            .unwrap()
            .agent_is_waiting(parent.id()),
        "parent room projection must flip to Waiting when cross-room child starts"
    );

    // Settle cross-room child task and notify via record_task_transition_notices:
    // child_room must refresh BEFORE parent_room even though parent_room.id() < child_room.id().
    let Outcome::Settled {
        task: done_task, ..
    } = state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: child_room.id().to_owned(),
            agent: child.id().to_owned(),
            prompt: child_task.prompt_id.clone(),
            run: "run-cross-1".into(),
            has_answer: true,
            cancelled: false,
            now: now + 10,
        })
        .expect("settle cross-room child task")
    else {
        panic!("expected settled task");
    };
    state.record_task_transition_notices([done_task]);
    assert!(
        !state
            .owned
            .session_projection
            .get(parent_room.id())
            .unwrap()
            .agent_is_waiting(parent.id()),
        "parent room projection must return to Idle once cross-room child ends, even when parent_room < child_room"
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObservedRow2448Status {
    Working,
    Waiting,
    Done,
    Idle,
    Error,
}

fn observe_row2448_all_views(
    state: &crate::runtime::state::KernelRuntimeState,
    session: &crate::session::RuntimeSession,
    agent: &crate::agent::AgentInstance,
    owner: &str,
    processes: &[crate::runtime::process_resources::SessionProcess],
) -> (
    ObservedRow2448Status,
    ObservedRow2448Status,
    Option<crate::local::AssistantActivity>,
    ObservedRow2448Status,
) {
    use crate::runtime::projection::{AgentRuntimeStatus, AgentWaitKind};
    use crate::runtime::room_list_activity::{
        room_list_agent_activity_summary, room_list_session_activity_summary,
    };
    use chariox_kernel_state::runtime::assistant_view::assistant_view_of;

    let page_row = room_list_agent_activity_summary(session, agent, owner);
    let page = if page_row.error {
        ObservedRow2448Status::Error
    } else if page_row.working {
        ObservedRow2448Status::Working
    } else if page_row.unread_idle_output {
        ObservedRow2448Status::Done
    } else if page_row.waiting {
        ObservedRow2448Status::Waiting
    } else {
        ObservedRow2448Status::Idle
    };

    let totals = room_list_session_activity_summary(session, owner);
    let totals_status = if totals.error_agent_count > 0 {
        ObservedRow2448Status::Error
    } else if totals.working_agent_count > 0 {
        ObservedRow2448Status::Working
    } else if totals.unread_idle_agent_count > 0 {
        ObservedRow2448Status::Done
    } else if totals.waiting_agent_count > 0 {
        ObservedRow2448Status::Waiting
    } else {
        ObservedRow2448Status::Idle
    };

    let assistant = assistant_view_of(session, "local").map(|view| view.activity);

    let pane_map = if processes.is_empty() {
        state.agent_activity_for_session_with_unread(session, Some(owner))
    } else {
        state
            .agent_activity_for_tree_with_processes(session, processes, false)
            .expect("blocking pane activity projection")
    };
    let pane_entry = pane_map.get(agent.id()).expect("agent in pane activity");
    let pane_has_wait = pane_entry.waiting
        || pane_entry
            .liveness
            .waiting_on
            .as_ref()
            .is_some_and(|w| w.kind != AgentWaitKind::Provider);
    let pane = match pane_entry.status {
        AgentRuntimeStatus::Error => ObservedRow2448Status::Error,
        AgentRuntimeStatus::Working => ObservedRow2448Status::Working,
        AgentRuntimeStatus::Idle | AgentRuntimeStatus::EndedDeadline => {
            if pane_has_wait {
                ObservedRow2448Status::Waiting
            } else if pane_entry.unread_idle_output {
                ObservedRow2448Status::Done
            } else {
                ObservedRow2448Status::Idle
            }
        }
    };

    (page, totals_status, assistant, pane)
}

/// Row 2448 Gap A: when a detached one-shot timer wake fires, `tick_timer_wakes` commits
/// `wake.state = "fired"` and synchronously runs `wake_notice -> refresh_wake_projection`
/// before `tokio::spawn(deliver_agent_inbox)` runs. Every snapshot published to clients across
/// page row, totals, assistant view, and pane must stay active (`Waiting` or `Working`) and
/// never drop to `Idle`.
#[tokio::test]
async fn row2448_gap_a_detached_wake_fire_must_not_publish_idle_before_delivery() {
    use crate::durable_state::agent_lifecycle::Outcome;
    use crate::session::SessionAssistant;

    for as_assistant in [false, true] {
        let state = crate::test_support::allocation::runtime_with_rooms(1);
        let mut room = state.owned.session_store.list_all_sessions().pop().unwrap();
        let owner = room.owner_user_id().to_owned();
        if as_assistant {
            room.set_assistant(Some(SessionAssistant::new("Assistant".into())));
            state
                .owned
                .session_store
                .write()
                .restore_session(room.clone());
        }
        let agent = state
            .owned
            .agent_store
            .get_session_agents(room.id())
            .pop()
            .unwrap();
        let now = crate::session::unix_epoch_ms();
        let due_ms = now + 5_000;

        let Outcome::Task(task) = state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: owner.clone(),
                room: room.id().into(),
                agent: agent.id().into(),
                prompt: "turn-gap-a".into(),
                run: None,
                now,
            })
            .unwrap()
        else {
            panic!("expected task");
        };
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": "wake-gap-a",
            "task_id": task.task_id,
            "room_id": room.id(),
            "agent_id": agent.id(),
            "registration_id": "completion-wake-gap-a",
            "kind": "timer",
            "label": "gap-a check",
            "state": "scheduled",
            "created_at_ms": now,
            "verified_at_ms": now,
            "next_due_ms": due_ms,
            "interval_ms": null,
            "command": [],
            "match_text": null,
            "matched_at_ms": null,
            "pid": null,
            "exit_code": null,
            "fire_count": 0,
            "missed_fires": 0,
            "last_fired_at_ms": null,
            "last_sequence": null,
            "last_delivery": null,
            "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null,
            "alerted_sequence": null
        }))
        .unwrap();
        state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::ArmWake {
                task: task.task_id.clone(),
                prompt: "turn-gap-a".into(),
                wake: Box::new(wake),
            })
            .unwrap();
        // Settle the turn WITHOUT yielding so the timer is a detached wake (task is Done,
        // wake is scheduled, unread output cleared at turn end).
        state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Settle {
                room: room.id().into(),
                agent: agent.id().into(),
                prompt: "turn-gap-a".into(),
                run: "run-gap-a".into(),
                has_answer: true,
                cancelled: false,
                now: now + 10,
            })
            .unwrap();
        let _ = state
            .owned
            .session_store
            .clear_agent_unread_output(room.id(), agent.id());

        // Snapshot 1: before timer fires -> Waiting everywhere.
        let before = state.owned.session_snapshot(room.id()).unwrap();
        let (page, totals, assistant, pane) =
            observe_row2448_all_views(&state, &before, &agent, &owner, &[]);
        assert_eq!(
            page,
            ObservedRow2448Status::Waiting,
            "before fire (as_assistant={as_assistant})"
        );
        assert_eq!(totals, ObservedRow2448Status::Waiting);
        assert_eq!(pane, ObservedRow2448Status::Waiting);
        if as_assistant {
            assert_eq!(assistant, Some(crate::local::AssistantActivity::Waiting));
        }

        // Fire the due timer via the real wake scheduler. `tick_timer_wakes` synchronously
        // refreshes and publishes the Room projection BEFORE the spawned delivery task runs.
        state.tick_timer_wakes(due_ms + 1, false).unwrap();

        // Snapshot 2: the exact published snapshot clients receive right after fire,
        // before deliver_agent_inbox activates the next prompt.
        let after_fire = state
            .owned
            .session_projection
            .get(room.id())
            .expect("published snapshot after wake fire");
        let (page, totals, assistant, pane) =
            observe_row2448_all_views(&state, &after_fire, &agent, &owner, &[]);
        assert!(
            matches!(
                page,
                ObservedRow2448Status::Waiting | ObservedRow2448Status::Working
            ),
            "Gap A (as_assistant={as_assistant}): page dropped to {page:?} right after wake fire"
        );
        assert!(
            matches!(
                totals,
                ObservedRow2448Status::Waiting | ObservedRow2448Status::Working
            ),
            "Gap A (as_assistant={as_assistant}): totals dropped to {totals:?} right after wake fire"
        );
        assert!(
            matches!(
                pane,
                ObservedRow2448Status::Waiting | ObservedRow2448Status::Working
            ),
            "Gap A (as_assistant={as_assistant}): pane dropped to {pane:?} right after wake fire"
        );
        if as_assistant {
            assert!(
                matches!(
                    assistant,
                    Some(
                        crate::local::AssistantActivity::Waiting
                            | crate::local::AssistantActivity::Working
                    )
                ),
                "Gap A: assistant dropped to {assistant:?} right after wake fire"
            );
        }
    }
}

/// Row 2448 Gap B:
/// 1. When a yielded Waiting task's wake is admitted via `Operation::TryAttempt`, `admit` flips
///    `task.state = ExecutionState::Working` and sets `pending_prompt_id = Some(...)` before
///    `activate_prompt` runs. Every published view must show `Working` (start accepted and on its
///    way), never `Idle`.
/// 2. When a prompt is already accepted in `queued_prompts` with no active prompt yet (e.g., cold
///    start or between two turns), every published view must show `Working`, never `Idle`.
#[tokio::test]
async fn row2448_gap_b_try_attempt_working_task_and_queued_prompt_must_not_drop_to_idle() {
    use crate::durable_state::agent_lifecycle::Outcome;
    use crate::session::{PromptQueueItem, PromptStatus, SessionAssistant};

    for as_assistant in [false, true] {
        let state = crate::test_support::allocation::runtime_with_rooms(1);
        let mut room = state.owned.session_store.list_all_sessions().pop().unwrap();
        let owner = room.owner_user_id().to_owned();
        if as_assistant {
            room.set_assistant(Some(SessionAssistant::new("Assistant".into())));
            state
                .owned
                .session_store
                .write()
                .restore_session(room.clone());
        }
        let agent = state
            .owned
            .agent_store
            .get_session_agents(room.id())
            .pop()
            .unwrap();
        let now = crate::session::unix_epoch_ms();
        let due_ms = now + 5_000;

        let Outcome::Task(task) = state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: owner.clone(),
                room: room.id().into(),
                agent: agent.id().into(),
                prompt: "turn-gap-b".into(),
                run: None,
                now,
            })
            .unwrap()
        else {
            panic!("expected task");
        };
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": "wake-gap-b",
            "task_id": task.task_id,
            "room_id": room.id(),
            "agent_id": agent.id(),
            "registration_id": "completion-wake-gap-b",
            "kind": "timer",
            "label": "gap-b yield timer",
            "state": "scheduled",
            "created_at_ms": now,
            "verified_at_ms": now,
            "next_due_ms": due_ms,
            "interval_ms": null,
            "command": [],
            "match_text": null,
            "matched_at_ms": null,
            "pid": null,
            "exit_code": null,
            "fire_count": 0,
            "missed_fires": 0,
            "last_fired_at_ms": null,
            "last_sequence": null,
            "last_delivery": null,
            "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null,
            "alerted_sequence": null
        }))
        .unwrap();
        state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::ArmWake {
                task: task.task_id.clone(),
                prompt: "turn-gap-b".into(),
                wake: Box::new(wake),
            })
            .unwrap();
        state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Yield {
                task: task.task_id.clone(),
                prompt: "turn-gap-b".into(),
                registrations: vec!["completion-wake-gap-b".into()],
                cursor: 0,
                deadline: Some(due_ms + 60_000),
                reason: "Wait for timer".into(),
                now: now + 5,
            })
            .unwrap();
        state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Settle {
                room: room.id().into(),
                agent: agent.id().into(),
                prompt: "turn-gap-b".into(),
                run: "run-gap-b".into(),
                has_answer: true,
                cancelled: false,
                now: now + 10,
            })
            .unwrap();
        let _ = state
            .owned
            .session_store
            .clear_agent_unread_output(room.id(), agent.id());

        // Step 1: yielded wait -> Waiting everywhere.
        let snap1 = state.owned.session_snapshot(room.id()).unwrap();
        let (page, totals, _, pane) =
            observe_row2448_all_views(&state, &snap1, &agent, &owner, &[]);
        assert_eq!(page, ObservedRow2448Status::Waiting);
        assert_eq!(totals, ObservedRow2448Status::Waiting);
        assert_eq!(pane, ObservedRow2448Status::Waiting);

        // Step 2: timer fires -> inbox row is pending.
        let Outcome::Wakes(fired) = state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::FireWakes { now: due_ms + 1 })
            .unwrap()
        else {
            panic!("expected fired wakes");
        };
        let sequence = fired[0].last_sequence.expect("fired wake sequence");
        let snap2 = state.owned.session_snapshot(room.id()).unwrap();
        let (page, totals, assistant, pane) =
            observe_row2448_all_views(&state, &snap2, &agent, &owner, &[]);
        assert!(
            matches!(
                page,
                ObservedRow2448Status::Waiting | ObservedRow2448Status::Working
            ),
            "Gap B step 2 (as_assistant={as_assistant}): page={page:?}"
        );
        assert!(matches!(
            totals,
            ObservedRow2448Status::Waiting | ObservedRow2448Status::Working
        ));
        assert!(matches!(
            pane,
            ObservedRow2448Status::Waiting | ObservedRow2448Status::Working
        ));
        if as_assistant {
            assert!(matches!(
                assistant,
                Some(
                    crate::local::AssistantActivity::Waiting
                        | crate::local::AssistantActivity::Working
                )
            ));
        }

        // Step 3: TryAttempt admits the wake into `submitting` and flips `task.state = Working`
        // + `pending_prompt_id = Some(...)`, BEFORE `activate_prompt` has run.
        state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::TryAttempt {
                room: room.id().into(),
                agent: agent.id().into(),
                sequence,
                prompt: "prompt-gap-b-wake".into(),
                target: None,
                run: None,
                now: due_ms + 2,
                work: None,
                through: sequence,
            })
            .unwrap();
        let snap3 = state.owned.session_snapshot(room.id()).unwrap();
        let (page, totals, assistant, pane) =
            observe_row2448_all_views(&state, &snap3, &agent, &owner, &[]);
        assert_eq!(
            page,
            ObservedRow2448Status::Working,
            "Gap B step 3 (as_assistant={as_assistant}): page dropped to {page:?} after TryAttempt before activate_prompt"
        );
        assert_eq!(
            totals,
            ObservedRow2448Status::Working,
            "Gap B step 3 (as_assistant={as_assistant}): totals dropped to {totals:?}"
        );
        assert_eq!(
            pane,
            ObservedRow2448Status::Working,
            "Gap B step 3 (as_assistant={as_assistant}): pane dropped to {pane:?}"
        );
        if as_assistant {
            assert_eq!(
                assistant,
                Some(crate::local::AssistantActivity::Working),
                "Gap B step 3: assistant dropped to {assistant:?}"
            );
        }

        // Part 2: held queued prompt on an errored agent (`active_prompt == None`) must keep
        // Error across page, totals, and pane (and Idle on assistant), never Working.
        let state2 = crate::test_support::allocation::runtime_with_rooms(1);
        let mut room2 = state2
            .owned
            .session_store
            .list_all_sessions()
            .pop()
            .unwrap();
        let owner2 = room2.owner_user_id().to_owned();
        if as_assistant {
            room2.set_assistant(Some(SessionAssistant::new("Assistant".into())));
            state2
                .owned
                .session_store
                .write()
                .restore_session(room2.clone());
        }
        let mut agent2 = state2
            .owned
            .agent_store
            .get_session_agents(room2.id())
            .pop()
            .unwrap();
        agent2.set_state(crate::agent::AgentState::Error);
        state2
            .owned
            .agent_store
            .write()
            .restore_agent(agent2.clone());
        state2
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(
                &room2,
                PromptQueueItem::new(
                    "queued-after-failure",
                    "att-1",
                    agent2.id(),
                    "hello",
                    PromptStatus::Queued,
                ),
                true,
            )
            .unwrap();
        let snap_q = state2.owned.session_snapshot(room2.id()).unwrap();
        let (page, totals, assistant, pane) =
            observe_row2448_all_views(&state2, &snap_q, &agent2, &owner2, &[]);
        assert_eq!(
            page,
            ObservedRow2448Status::Error,
            "failed agent with held queued prompt (as_assistant={as_assistant}): page={page:?}"
        );
        assert_eq!(totals, ObservedRow2448Status::Error);
        assert_eq!(pane, ObservedRow2448Status::Error);
        if as_assistant {
            assert_eq!(assistant, Some(crate::local::AssistantActivity::Idle));
        }
    }
}

/// Row 2448 Gap C: what the pane counts as waiting (held/paused agent command in `SessionProcess`,
/// or a live `AwaitedWorker` in `agent_run_waiters`) must match page row, totals, and assistant.
#[tokio::test]
async fn row2448_gap_c_pane_process_wait_and_awaited_worker_must_match_page_and_totals() {
    use crate::runtime::process_resources::{PreparedDomain, SessionProcessOwner};
    use crate::session::SessionAssistant;

    for as_assistant in [false, true] {
        // Sub-case C1: paused/held process registered under an idle agent through the real
        // process_resources domain must mark page, totals, assistant, and pane as Waiting, and
        // return all of them to Idle once cleared.
        let state = crate::test_support::allocation::runtime_with_rooms(1);
        let mut room = state.owned.session_store.list_all_sessions().pop().unwrap();
        let owner = room.owner_user_id().to_owned();
        if as_assistant {
            room.set_assistant(Some(SessionAssistant::new("Assistant".into())));
            state
                .owned
                .session_store
                .write()
                .restore_session(room.clone());
        }
        let agent = state
            .owned
            .agent_store
            .get_session_agents(room.id())
            .pop()
            .unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep child");
        let domain = PreparedDomain::for_tests()
            .start(child.id())
            .expect("start test process domain");
        let key = format!("row2448-gap-c-{}-{}", room.id(), as_assistant);
        domain.bind_key(&key);
        domain.list_as(room.id(), SessionProcessOwner::Agent(agent.id().to_owned()));
        domain.record_frozen_for_test(child.id());

        let snap = state.owned.session_snapshot(room.id()).unwrap();
        let (page, totals, assistant, pane) =
            observe_row2448_all_views(&state, &snap, &agent, &owner, &[]);
        assert_eq!(
            pane,
            ObservedRow2448Status::Waiting,
            "Gap C1 (as_assistant={as_assistant}): pane sees held/paused agent process as Waiting"
        );
        assert_eq!(
            page, pane,
            "Gap C1 (as_assistant={as_assistant}): page ({page:?}) disagrees with pane ({pane:?})"
        );
        assert_eq!(
            totals, pane,
            "Gap C1 (as_assistant={as_assistant}): totals ({totals:?}) disagrees with pane ({pane:?})"
        );
        if as_assistant {
            assert_eq!(assistant, Some(crate::local::AssistantActivity::Waiting));
        }

        domain.clear_frozen_for_test(child.id());
        let _ = child.kill();
        let _ = child.wait();
        drop(domain);

        let snap_after_proc = state.owned.session_snapshot(room.id()).unwrap();
        let (page_after, totals_after, assistant_after, pane_after) =
            observe_row2448_all_views(&state, &snap_after_proc, &agent, &owner, &[]);
        assert_eq!(page_after, ObservedRow2448Status::Idle);
        assert_eq!(totals_after, ObservedRow2448Status::Idle);
        assert_eq!(pane_after, ObservedRow2448Status::Idle);
        if as_assistant {
            assert_eq!(assistant_after, Some(crate::local::AssistantActivity::Idle));
        }

        // Sub-case C2: live AwaitedWorker in agent_run_waiters with no active prompt.
        let mut rx = state
            .owned
            .agent_run_waiters
            .register(agent.id(), "worker-1", "helper");
        let snap_w = state.owned.session_snapshot(room.id()).unwrap();
        let (page_w, totals_w, assistant_w, pane_w) =
            observe_row2448_all_views(&state, &snap_w, &agent, &owner, &[]);
        assert_eq!(
            pane_w,
            ObservedRow2448Status::Waiting,
            "Gap C2 (as_assistant={as_assistant}): pane sees live AwaitedWorker as Waiting"
        );
        assert_eq!(
            page_w, pane_w,
            "Gap C2 (as_assistant={as_assistant}): page ({page_w:?}) disagrees with pane ({pane_w:?})"
        );
        assert_eq!(
            totals_w, pane_w,
            "Gap C2 (as_assistant={as_assistant}): totals ({totals_w:?}) disagrees with pane ({pane_w:?})"
        );
        if as_assistant {
            assert_eq!(assistant_w, Some(crate::local::AssistantActivity::Waiting));
        }

        let _ = state.owned.agent_run_waiters.abandon("worker-1", &mut rx);
        let snap_w_after = state.owned.session_snapshot(room.id()).unwrap();
        let (page_wa, totals_wa, assistant_wa, pane_wa) =
            observe_row2448_all_views(&state, &snap_w_after, &agent, &owner, &[]);
        assert_eq!(page_wa, ObservedRow2448Status::Idle);
        assert_eq!(totals_wa, ObservedRow2448Status::Idle);
        assert_eq!(pane_wa, ObservedRow2448Status::Idle);
        if as_assistant {
            assert_eq!(assistant_wa, Some(crate::local::AssistantActivity::Idle));
        }

        // Negative invariant: a quiet queued message (urgent = false) must NOT mark an idle agent
        // Waiting or Working by itself.
        let mut quiet = crate::durable_state::agent_lifecycle::occurrence(
            room.id(),
            agent.id(),
            "peer-agent",
            "quiet-msg-1",
            "message",
            serde_json::json!({
                "message": "for your next turn",
                "sender_agent_id": "peer-agent",
            }),
        );
        quiet.urgent = false;
        state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Occur(quiet))
            .unwrap();
        let snap_quiet = state.owned.session_snapshot(room.id()).unwrap();
        let (page_q, totals_q, assistant_q, pane_q) =
            observe_row2448_all_views(&state, &snap_quiet, &agent, &owner, &[]);
        assert_eq!(
            page_q,
            ObservedRow2448Status::Idle,
            "a quiet queued message must not mark an idle agent Waiting or Working"
        );
        assert_eq!(totals_q, ObservedRow2448Status::Idle);
        assert_eq!(pane_q, ObservedRow2448Status::Idle);
        if as_assistant {
            assert_eq!(assistant_q, Some(crate::local::AssistantActivity::Idle));
        }
    }
}

/// Row 2448 + Row 2995 verification: a parent (with unread output from its finished turn) that
/// has 4 running direct sub-agents must stay `Waiting` across page row, totals, pane, and
/// assistant view while any sub-agent runs, and leave `Waiting` once all 4 finish.
#[tokio::test]
async fn row2448_row2995_four_running_direct_sub_agents_keep_parent_waiting_everywhere() {
    use crate::agent::{AgentInstance, AgentRef, GridPosition};
    use crate::durable_state::agent_lifecycle::Outcome;
    use crate::session::SessionAssistant;

    for as_assistant in [false, true] {
        let state = crate::test_support::allocation::runtime_with_rooms(1);
        let mut room = state.owned.session_store.list_all_sessions().pop().unwrap();
        let owner = room.owner_user_id().to_owned();
        if as_assistant {
            room.set_assistant(Some(SessionAssistant::new("Assistant".into())));
            state
                .owned
                .session_store
                .write()
                .restore_session(room.clone());
        }
        let parent = state
            .owned
            .agent_store
            .get_session_agents(room.id())
            .pop()
            .unwrap();

        // Record unread output on the parent's finished turn (ensuring running children keep the
        // page in Waiting rather than falling back to Done).
        {
            let mut sessions = state.owned.session_store.write();
            let mut s = sessions.get_session(room.id()).unwrap();
            s.note_agent_output_sequence(parent.id(), 42);
            sessions.restore_session(s);
        }

        let now = crate::session::unix_epoch_ms();
        let mut children = Vec::new();
        for idx in 1..=4 {
            let mut child = AgentInstance::new(
                format!("agent-child-{idx}"),
                format!("ref-child-{idx}"),
                room.id(),
                Some(format!("Child{idx}")),
                "codex",
                None,
                None,
                None,
                GridPosition::new(idx, 0, 1, 1),
            );
            child.set_parent_agent(Some(AgentRef::local(parent.id())));
            state.owned.agent_store.write().restore_agent(child.clone());
            let Outcome::Task(task) = state
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::Begin {
                    owner: owner.clone(),
                    room: room.id().into(),
                    agent: child.id().into(),
                    prompt: format!("child-prompt-{idx}"),
                    run: Some(format!("child-run-{idx}")),
                    now: now + idx as u64,
                })
                .unwrap()
            else {
                panic!("expected child task");
            };
            children.push((child, task));

            // Check every intermediate state as children 1..=4 start.
            let snap = state.owned.session_snapshot(room.id()).unwrap();
            let (page, totals, assistant, pane) =
                observe_row2448_all_views(&state, &snap, &parent, &owner, &[]);
            assert_eq!(
                page,
                ObservedRow2448Status::Waiting,
                "child {idx} running (as_assistant={as_assistant})"
            );
            assert_eq!(totals, ObservedRow2448Status::Waiting, "child {idx} totals");
            assert_eq!(pane, ObservedRow2448Status::Waiting, "child {idx} pane");
            if as_assistant {
                assert_eq!(assistant, Some(crate::local::AssistantActivity::Waiting));
            }
        }

        // Finish children 1..=3: parent must remain Waiting on child 4.
        for (idx, (child, task)) in children.iter().take(3).enumerate() {
            state
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::Settle {
                    room: room.id().into(),
                    agent: child.id().into(),
                    prompt: task.prompt_id.clone(),
                    run: format!("child-run-{}", idx + 1),
                    has_answer: true,
                    cancelled: false,
                    now: now + 100 + idx as u64,
                })
                .unwrap();
            let snap = state.owned.session_snapshot(room.id()).unwrap();
            let (page, totals, assistant, pane) =
                observe_row2448_all_views(&state, &snap, &parent, &owner, &[]);
            assert_eq!(
                page,
                ObservedRow2448Status::Waiting,
                "after child {} ended",
                idx + 1
            );
            assert_eq!(totals, ObservedRow2448Status::Waiting);
            assert_eq!(pane, ObservedRow2448Status::Waiting);
            if as_assistant {
                assert_eq!(assistant, Some(crate::local::AssistantActivity::Waiting));
            }
        }

        // Finish child 4: parent leaves Waiting everywhere.
        let (last_child, last_task) = &children[3];
        state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Settle {
                room: room.id().into(),
                agent: last_child.id().into(),
                prompt: last_task.prompt_id.clone(),
                run: "child-run-4".into(),
                has_answer: true,
                cancelled: false,
                now: now + 200,
            })
            .unwrap();
        let snap_done = state.owned.session_snapshot(room.id()).unwrap();
        let (page, totals, assistant, pane) =
            observe_row2448_all_views(&state, &snap_done, &parent, &owner, &[]);
        assert_eq!(page, ObservedRow2448Status::Done);
        assert_eq!(totals, ObservedRow2448Status::Done);
        assert_eq!(pane, ObservedRow2448Status::Done);
        if as_assistant {
            assert_eq!(assistant, Some(crate::local::AssistantActivity::Idle));
        }
    }
}

/// Row 2448 truth table: every live state checked through `RuntimeSession::agent_live_status`
/// across all four places — Room list, Room totals, Pane (including explicit `pane.waiting`),
/// and Assistants view — for both a normal Room and an Assistant Room.
#[tokio::test]
async fn row2448_truth_table_all_states_across_all_four_places() {
    use crate::agent::{
        AgentInstance, AgentRef, AgentState, GridPosition, UsageLimitStop, UsageLimitStopState,
    };
    use crate::durable_state::agent_lifecycle::{ExecutionState, InboxEvent, Outcome};
    use crate::local::AssistantActivity;
    use crate::runtime::process_resources::{PreparedDomain, SessionProcessOwner};
    use crate::runtime::projection::AgentRuntimeStatus;
    use crate::runtime::room_list_activity::{
        room_list_agent_activity_summary, room_list_session_activity_summary,
    };
    use crate::session::{PromptQueueItem, PromptStatus, SessionAssistant};
    use chariox_kernel_state::runtime::assistant_view::assistant_view_of;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct ExpectedPlaces {
        room_working: bool,
        room_error: bool,
        room_waiting: bool,
        room_unread: bool,
        pane_status: AgentRuntimeStatus,
        pane_waiting: bool,
        pane_unread: bool,
        assistant: AssistantActivity,
    }

    const IDLE: ExpectedPlaces = ExpectedPlaces {
        room_working: false,
        room_error: false,
        room_waiting: false,
        room_unread: false,
        pane_status: AgentRuntimeStatus::Idle,
        pane_waiting: false,
        pane_unread: false,
        assistant: AssistantActivity::Idle,
    };
    const DONE: ExpectedPlaces = ExpectedPlaces {
        room_working: false,
        room_error: false,
        room_waiting: false,
        room_unread: true,
        pane_status: AgentRuntimeStatus::Idle,
        pane_waiting: false,
        pane_unread: true,
        assistant: AssistantActivity::Idle,
    };
    const WORKING: ExpectedPlaces = ExpectedPlaces {
        room_working: true,
        room_error: false,
        room_waiting: false,
        room_unread: false,
        pane_status: AgentRuntimeStatus::Working,
        pane_waiting: false,
        pane_unread: false,
        assistant: AssistantActivity::Working,
    };
    const WAITING: ExpectedPlaces = ExpectedPlaces {
        room_working: false,
        room_error: false,
        room_waiting: true,
        room_unread: false,
        pane_status: AgentRuntimeStatus::Idle,
        pane_waiting: true,
        pane_unread: false,
        assistant: AssistantActivity::Waiting,
    };
    const ERROR_IDLE_ASST: ExpectedPlaces = ExpectedPlaces {
        room_working: false,
        room_error: true,
        room_waiting: false,
        room_unread: false,
        pane_status: AgentRuntimeStatus::Error,
        pane_waiting: false,
        pane_unread: false,
        assistant: AssistantActivity::Idle,
    };
    const ERROR_WAITING_ASST: ExpectedPlaces = ExpectedPlaces {
        room_working: false,
        room_error: true,
        room_waiting: false,
        room_unread: false,
        pane_status: AgentRuntimeStatus::Error,
        pane_waiting: false,
        pane_unread: false,
        assistant: AssistantActivity::Waiting,
    };

    #[derive(Debug, Clone, Copy)]
    enum Case {
        IdleRead,
        DoneUnread,
        WorkingActivePrompt,
        WorkingSubmittingInbox,
        WorkingSubmittingInboxBeforeBind,
        WorkingSubmittingInboxLeased,
        WorkingDurablePendingPrompt,
        WaitingScheduledTimer,
        WaitingYieldedTask,
        WaitingHeldCommand,
        WaitingOpenCard,
        WaitingRunningChild,
        WaitingAwaitedWorker,
        WaitingPendingWakeOnIdle,
        QuietQueuedMessage,
        PausedGoalWithDeferredWake,
        BlockedTaskWithDeferredWake,
        CancelledPausedGoalThenDoneWithWake,
        FailedWithQueuedPromptAndDeferredWake,
        FailedWithLiveTimer,
        FailedWithLiveCard,
        FailedWithRunningChild,
        FailedWithHeldCommand,
        UsageLimitAskingWithQueuedAndWake,
        UsageLimitDeclinedWithQueuedAndWake,
        UsageLimitArmedWithQueuedAndWake,
        OwnerStoppedWithDeferredWakeAfter35RoomTurns,
        OwnerStoppedWithSubmittingSteer,
        FailedWithSubmittingSteer,
        PreRestartSubmittingInbox,
    }

    let cases: &[(Case, &str, ExpectedPlaces)] = &[
        (Case::IdleRead, "idle (read)", IDLE),
        (Case::DoneUnread, "done (unread)", DONE),
        (
            Case::WorkingActivePrompt,
            "working (active prompt)",
            WORKING,
        ),
        (
            Case::WorkingSubmittingInbox,
            "working (submitting inbox)",
            WORKING,
        ),
        (
            Case::WorkingSubmittingInboxBeforeBind,
            "working (submitting inbox before bind)",
            WORKING,
        ),
        (
            Case::WorkingSubmittingInboxLeased,
            "working (submitting inbox leased)",
            WORKING,
        ),
        (
            Case::WorkingDurablePendingPrompt,
            "working (durable task pending prompt)",
            WORKING,
        ),
        (Case::WaitingScheduledTimer, "waiting (timer)", WAITING),
        (Case::WaitingYieldedTask, "waiting (yielded task)", WAITING),
        (
            Case::WaitingHeldCommand,
            "waiting (program/held command)",
            WAITING,
        ),
        (Case::WaitingOpenCard, "waiting (open card)", WAITING),
        (
            Case::WaitingRunningChild,
            "waiting (running child)",
            WAITING,
        ),
        (
            Case::WaitingAwaitedWorker,
            "waiting (awaited worker)",
            WAITING,
        ),
        (
            Case::WaitingPendingWakeOnIdle,
            "waiting (pending wake on idle)",
            WAITING,
        ),
        (Case::QuietQueuedMessage, "quiet queued message", IDLE),
        (
            Case::PausedGoalWithDeferredWake,
            "paused goal + deferred wake",
            IDLE,
        ),
        (
            Case::BlockedTaskWithDeferredWake,
            "blocked task + deferred wake",
            IDLE,
        ),
        (
            Case::CancelledPausedGoalThenDoneWithWake,
            "cancelled paused goal then done + new wake",
            WORKING,
        ),
        (
            Case::FailedWithQueuedPromptAndDeferredWake,
            "failed + queued prompt + deferred wake",
            ERROR_IDLE_ASST,
        ),
        (
            Case::FailedWithLiveTimer,
            "failed + live timer",
            ERROR_WAITING_ASST,
        ),
        (
            Case::FailedWithLiveCard,
            "failed + live card",
            ERROR_WAITING_ASST,
        ),
        (
            Case::FailedWithRunningChild,
            "failed + running child",
            ERROR_WAITING_ASST,
        ),
        (
            Case::FailedWithHeldCommand,
            "failed + held command",
            ERROR_WAITING_ASST,
        ),
        (
            Case::UsageLimitAskingWithQueuedAndWake,
            "usage limit (asking) + queued + wake",
            ERROR_IDLE_ASST,
        ),
        (
            Case::UsageLimitDeclinedWithQueuedAndWake,
            "usage limit (declined) + queued + wake",
            ERROR_IDLE_ASST,
        ),
        (
            Case::UsageLimitArmedWithQueuedAndWake,
            "usage limit (armed) + queued + wake",
            WAITING,
        ),
        (
            Case::OwnerStoppedWithDeferredWakeAfter35RoomTurns,
            "owner-stopped + deferred wake past 32 Room turns",
            IDLE,
        ),
        (
            Case::OwnerStoppedWithSubmittingSteer,
            "owner-stopped + in-flight submitting steer",
            IDLE,
        ),
        (
            Case::FailedWithSubmittingSteer,
            "failed + in-flight submitting steer",
            ERROR_IDLE_ASST,
        ),
        (
            Case::PreRestartSubmittingInbox,
            "pre-restart stale-epoch submitting inbox row",
            WAITING,
        ),
    ];

    let append_urgent_message = |state: &crate::runtime::state::KernelRuntimeState,
                                 room_id: &str,
                                 agent_id: &str,
                                 occurrence: &str,
                                 urgent: bool,
                                 now: u64|
     -> u64 {
        let msg = InboxEvent {
            sequence: 0,
            room_id: room_id.to_owned(),
            agent_id: agent_id.to_owned(),
            source_id: "peer-sender".to_owned(),
            occurrence_id: occurrence.to_owned(),
            kind: "message".to_owned(),
            payload: serde_json::json!({ "message": "ping", "sender_agent_id": "peer-sender" }),
            urgent,
            reply_requested: false,
            state: "pending".to_owned(),
            prompt_id: None,
            target_prompt_id: None,
            provider_run_id: None,
            arrived_at_ms: Some(now),
            attempted_at_ms: None,
            submit_epoch: None,
            resumed_at_ms: None,
        };
        let Outcome::Event(ev) = state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Occur(msg))
            .unwrap()
        else {
            panic!("expected inbox event");
        };
        ev.sequence
    };

    for (case, label, expected) in cases {
        let case = *case;
        let label = *label;
        for as_assistant in [false, true] {
            let state = crate::test_support::allocation::runtime_with_rooms(1);
            let mut room = state.owned.session_store.list_all_sessions().pop().unwrap();
            let owner = room.owner_user_id().to_owned();
            if as_assistant {
                room.set_assistant(Some(SessionAssistant::new("Assistant".into())));
                state
                    .owned
                    .session_store
                    .write()
                    .restore_session(room.clone());
            }
            let mut agent = state
                .owned
                .agent_store
                .get_session_agents(room.id())
                .pop()
                .unwrap();
            let now = crate::session::unix_epoch_ms();
            let mut held_child = None;
            let mut awaited_rx = None;

            match case {
                Case::IdleRead => {}
                Case::DoneUnread => {
                    let mut sessions = state.owned.session_store.write();
                    let mut s = sessions.get_session(room.id()).unwrap();
                    s.note_agent_output_sequence(agent.id(), 10);
                    sessions.restore_session(s);
                }
                Case::WorkingActivePrompt => {
                    state
                        .owned
                        .prompt_state_owner
                        .submit_prepared_prompt(
                            &room,
                            PromptQueueItem::new(
                                "p-active",
                                "att-active",
                                agent.id(),
                                "run turn",
                                PromptStatus::Running,
                            ),
                            false,
                        )
                        .unwrap();
                }
                Case::WorkingSubmittingInbox => {
                    let seq =
                        append_urgent_message(&state, room.id(), agent.id(), "occ-sub", true, now);
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::TryAttempt {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            prompt: "p-sub".into(),
                            target: None,
                            run: None,
                            now: now + 1,
                            work: None,
                            through: seq,
                        })
                        .unwrap();
                    let current_epoch = state.owned.provider_store.structured_submit_epoch();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::BindSubmission {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            prompt: "p-sub".into(),
                            target: None,
                            run: "run-sub".into(),
                            submit_epoch: current_epoch,
                            before_send: true,
                            now: now + 2,
                        })
                        .unwrap();
                }
                Case::WorkingSubmittingInboxBeforeBind => {
                    let seq = append_urgent_message(
                        &state,
                        room.id(),
                        agent.id(),
                        "occ-sub-pre-bind",
                        true,
                        now,
                    );
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::TryAttempt {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            prompt: "p-sub-pre-bind".into(),
                            target: None,
                            run: None,
                            now: now + 1,
                            work: None,
                            through: seq,
                        })
                        .unwrap();
                }
                Case::WorkingSubmittingInboxLeased => {
                    let seq = append_urgent_message(
                        &state,
                        room.id(),
                        agent.id(),
                        "occ-sub-leased",
                        true,
                        now,
                    );
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::TryAttempt {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            prompt: "p-sub-leased".into(),
                            target: None,
                            run: None,
                            now: now + 1,
                            work: None,
                            through: seq,
                        })
                        .unwrap();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::BindSubmission {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            prompt: "p-sub-leased".into(),
                            target: None,
                            run: "leased:agent-remote:run-sub-leased".into(),
                            submit_epoch: 0,
                            before_send: false,
                            now: now + 2,
                        })
                        .unwrap();
                }
                Case::WorkingDurablePendingPrompt => {
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Begin {
                            owner: owner.clone(),
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-initial".into(),
                            run: Some("run-initial".into()),
                            now,
                        })
                        .unwrap();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::PrepareCatalogContinuation {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-initial".into(),
                            run: "run-initial".into(),
                            next_prompt: "task-catalog:p-initial".into(),
                            now: now + 1,
                        })
                        .unwrap();
                }
                Case::WaitingScheduledTimer | Case::FailedWithLiveTimer => {
                    let Outcome::Task(task) = state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Begin {
                            owner: owner.clone(),
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-timer".into(),
                            run: None,
                            now,
                        })
                        .unwrap()
                    else {
                        panic!("expected task");
                    };
                    let wake: AgentWake = serde_json::from_value(serde_json::json!({
                        "id": "wake-table-timer",
                        "task_id": task.task_id,
                        "room_id": room.id(),
                        "agent_id": agent.id(),
                        "registration_id": "completion-wake-table-timer",
                        "kind": "timer",
                        "label": "check later",
                        "state": "scheduled",
                        "created_at_ms": now,
                        "verified_at_ms": now,
                        "next_due_ms": now + 60_000,
                        "interval_ms": null,
                        "command": [],
                        "match_text": null,
                        "matched_at_ms": null,
                        "pid": null,
                        "exit_code": null,
                        "fire_count": 0,
                        "missed_fires": 0,
                        "last_fired_at_ms": null,
                        "last_sequence": null,
                        "last_delivery": null,
                        "last_delivered_at_ms": null,
                        "last_acknowledged_at_ms": null,
                        "alerted_sequence": null
                    }))
                    .unwrap();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::ArmWake {
                            task: task.task_id,
                            prompt: "p-timer".into(),
                            wake: Box::new(wake),
                        })
                        .unwrap();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Settle {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-timer".into(),
                            run: "run-timer".into(),
                            has_answer: true,
                            cancelled: false,
                            now: now + 5,
                        })
                        .unwrap();
                    if matches!(case, Case::FailedWithLiveTimer) {
                        agent.set_state(AgentState::Error);
                        state.owned.agent_store.write().restore_agent(agent.clone());
                    }
                }
                Case::WaitingYieldedTask => {
                    let Outcome::Task(task) = state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Begin {
                            owner: owner.clone(),
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-yield".into(),
                            run: None,
                            now,
                        })
                        .unwrap()
                    else {
                        panic!("expected task");
                    };
                    let wake: AgentWake = serde_json::from_value(serde_json::json!({
                        "id": "wake-table-yield",
                        "task_id": task.task_id,
                        "room_id": room.id(),
                        "agent_id": agent.id(),
                        "registration_id": "completion-wake-table-yield",
                        "kind": "timer",
                        "label": "yield wait",
                        "state": "scheduled",
                        "created_at_ms": now,
                        "verified_at_ms": now,
                        "next_due_ms": now + 60_000,
                        "interval_ms": null,
                        "command": [],
                        "match_text": null,
                        "matched_at_ms": null,
                        "pid": null,
                        "exit_code": null,
                        "fire_count": 0,
                        "missed_fires": 0,
                        "last_fired_at_ms": null,
                        "last_sequence": null,
                        "last_delivery": null,
                        "last_delivered_at_ms": null,
                        "last_acknowledged_at_ms": null,
                        "alerted_sequence": null
                    }))
                    .unwrap();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::ArmWake {
                            task: task.task_id.clone(),
                            prompt: "p-yield".into(),
                            wake: Box::new(wake),
                        })
                        .unwrap();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Yield {
                            task: task.task_id,
                            prompt: "p-yield".into(),
                            registrations: vec!["completion-wake-table-yield".into()],
                            cursor: 0,
                            deadline: Some(now + 60_000),
                            reason: "waiting for check".into(),
                            now: now + 2,
                        })
                        .unwrap();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Settle {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-yield".into(),
                            run: "run-yield".into(),
                            has_answer: true,
                            cancelled: false,
                            now: now + 3,
                        })
                        .unwrap();
                }
                Case::WaitingHeldCommand | Case::FailedWithHeldCommand => {
                    let child = std::process::Command::new("sleep")
                        .arg("30")
                        .spawn()
                        .expect("spawn sleep child");
                    let domain = PreparedDomain::for_tests()
                        .start(child.id())
                        .expect("start test process domain");
                    let key = format!("row2448-table-{}-{as_assistant}", room.id());
                    domain.bind_key(&key);
                    domain.list_as(room.id(), SessionProcessOwner::Agent(agent.id().to_owned()));
                    domain.record_frozen_for_test(child.id());
                    held_child = Some((child, domain));
                    if matches!(case, Case::FailedWithHeldCommand) {
                        agent.set_state(AgentState::Error);
                        state.owned.agent_store.write().restore_agent(agent.clone());
                    }
                }
                Case::WaitingOpenCard | Case::FailedWithLiveCard => {
                    let card = RuntimeInteraction::for_kernel_operation(
                        "card-table-1",
                        "card-table-1",
                        "Question",
                        "Proceed?",
                        vec![],
                    )
                    .with_card_type("Question")
                    .with_related_agent_id(agent.id().to_owned());
                    let mut sessions = state.owned.session_store.write();
                    let mut s = sessions.get_session(room.id()).unwrap();
                    s.add_interaction_fixture(card);
                    sessions.restore_session(s);
                    if matches!(case, Case::FailedWithLiveCard) {
                        agent.set_state(AgentState::Error);
                        state.owned.agent_store.write().restore_agent(agent.clone());
                    }
                }
                Case::WaitingRunningChild | Case::FailedWithRunningChild => {
                    let mut child = AgentInstance::new(
                        "worker-child-sub",
                        "ref-child-sub",
                        room.id(),
                        Some("Sub".into()),
                        "codex",
                        None,
                        None,
                        None,
                        GridPosition::new(1, 0, 1, 1),
                    );
                    child.set_parent_agent(Some(AgentRef::local(agent.id())));
                    state.owned.agent_store.write().restore_agent(child.clone());
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Begin {
                            owner: owner.clone(),
                            room: room.id().into(),
                            agent: child.id().into(),
                            prompt: "p-child".into(),
                            run: Some("run-child".into()),
                            now,
                        })
                        .unwrap();
                    if matches!(case, Case::FailedWithRunningChild) {
                        agent.set_state(AgentState::Error);
                        state.owned.agent_store.write().restore_agent(agent.clone());
                    }
                }
                Case::WaitingAwaitedWorker => {
                    awaited_rx = Some(state.owned.agent_run_waiters.register(
                        agent.id(),
                        "remote-worker-alpha",
                        "helper",
                    ));
                }
                Case::WaitingPendingWakeOnIdle => {
                    let wake_ev = InboxEvent {
                        sequence: 0,
                        room_id: room.id().to_owned(),
                        agent_id: agent.id().to_owned(),
                        source_id: "wake-source".to_owned(),
                        occurrence_id: "occ-source-wake".to_owned(),
                        kind: "source_completed".to_owned(),
                        payload: serde_json::json!({ "source_id": "wake-source" }),
                        urgent: false,
                        reply_requested: false,
                        state: "pending".to_owned(),
                        prompt_id: None,
                        target_prompt_id: None,
                        provider_run_id: None,
                        arrived_at_ms: Some(now),
                        attempted_at_ms: None,
                        submit_epoch: None,
                        resumed_at_ms: None,
                    };
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Occur(wake_ev))
                        .unwrap();
                }
                Case::QuietQueuedMessage => {
                    append_urgent_message(&state, room.id(), agent.id(), "occ-quiet", false, now);
                }
                Case::PausedGoalWithDeferredWake => {
                    let Outcome::Task(task) = state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Begin {
                            owner: owner.clone(),
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-goal".into(),
                            run: None,
                            now,
                        })
                        .unwrap()
                    else {
                        panic!("expected task");
                    };
                    let Outcome::Task(goal_task) = state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::StartGoal {
                            task: task.task_id,
                            owner: owner.clone(),
                            objective: "watch builds".into(),
                            minutes: 10,
                            now: now + 1,
                        })
                        .unwrap()
                    else {
                        panic!("expected goal task");
                    };
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::ControlGoal {
                            task: goal_task.task_id,
                            owner: owner.clone(),
                            revision: goal_task.revision,
                            action: "pause".into(),
                            value: None,
                            now: now + 2,
                        })
                        .unwrap();
                    append_urgent_message(
                        &state,
                        room.id(),
                        agent.id(),
                        "occ-paused",
                        true,
                        now + 3,
                    );
                }
                Case::BlockedTaskWithDeferredWake => {
                    let Outcome::Task(task) = state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Begin {
                            owner: owner.clone(),
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-blocked".into(),
                            run: None,
                            now,
                        })
                        .unwrap()
                    else {
                        panic!("expected task");
                    };
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Block {
                            task: task.task_id,
                            prompt: "p-blocked".into(),
                            reason: "needs owner reply".into(),
                        })
                        .unwrap();
                    append_urgent_message(
                        &state,
                        room.id(),
                        agent.id(),
                        "occ-blocked",
                        true,
                        now + 2,
                    );
                }
                Case::CancelledPausedGoalThenDoneWithWake => {
                    let Outcome::Task(task) = state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Begin {
                            owner: owner.clone(),
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-goal-cancel".into(),
                            run: None,
                            now,
                        })
                        .unwrap()
                    else {
                        panic!("expected task");
                    };
                    let Outcome::Task(goal_task) = state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::StartGoal {
                            task: task.task_id,
                            owner: owner.clone(),
                            objective: "old goal".into(),
                            minutes: 10,
                            now: now + 1,
                        })
                        .unwrap()
                    else {
                        panic!("expected goal task");
                    };
                    let Outcome::Task(paused_task) = state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::ControlGoal {
                            task: goal_task.task_id,
                            owner: owner.clone(),
                            revision: goal_task.revision,
                            action: "pause".into(),
                            value: None,
                            now: now + 2,
                        })
                        .unwrap()
                    else {
                        panic!("expected paused goal");
                    };
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::ControlGoal {
                            task: paused_task.task_id,
                            owner: owner.clone(),
                            revision: paused_task.revision,
                            action: "cancel".into(),
                            value: None,
                            now: now + 3,
                        })
                        .unwrap();
                    // A later normal turn runs and completes, leaving the cancelled paused goal
                    // in visible_agent_tasks; a new urgent wake must now show Waiting.
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Begin {
                            owner: owner.clone(),
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-after-cancel".into(),
                            run: None,
                            now: now + 4,
                        })
                        .unwrap();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Settle {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-after-cancel".into(),
                            run: "run-after-cancel".into(),
                            has_answer: true,
                            cancelled: false,
                            now: now + 5,
                        })
                        .unwrap();
                    append_urgent_message(
                        &state,
                        room.id(),
                        agent.id(),
                        "occ-after-goal-cancel",
                        true,
                        now + 6,
                    );
                }
                Case::FailedWithQueuedPromptAndDeferredWake => {
                    agent.set_state(AgentState::Error);
                    state.owned.agent_store.write().restore_agent(agent.clone());
                    state
                        .owned
                        .prompt_state_owner
                        .submit_prepared_prompt(
                            &room,
                            PromptQueueItem::new(
                                "p-queued-err",
                                "att-queued-err",
                                agent.id(),
                                "queued while failed",
                                PromptStatus::Queued,
                            ),
                            true,
                        )
                        .unwrap();
                    append_urgent_message(&state, room.id(), agent.id(), "occ-err", true, now);
                }
                Case::UsageLimitAskingWithQueuedAndWake
                | Case::UsageLimitDeclinedWithQueuedAndWake
                | Case::UsageLimitArmedWithQueuedAndWake => {
                    let (stop_state, resumes_at_ms) = match case {
                        Case::UsageLimitAskingWithQueuedAndWake => {
                            (UsageLimitStopState::Asking, None)
                        }
                        Case::UsageLimitDeclinedWithQueuedAndWake => {
                            (UsageLimitStopState::Declined, None)
                        }
                        Case::UsageLimitArmedWithQueuedAndWake => (
                            UsageLimitStopState::Armed {
                                at_ms: now + 60_000,
                            },
                            Some(now + 60_000),
                        ),
                        _ => unreachable!(),
                    };
                    agent.set_state(AgentState::Error);
                    agent.set_usage_limit_stop(Some(UsageLimitStop {
                        prompt_id: "p-ul".into(),
                        provider: agent.provider().into(),
                        account_profile: agent.provider_account_profile().into(),
                        account_label: "Work".into(),
                        stopped_at_ms: now,
                        resumes_at_ms,
                        refused: 0,
                        state: stop_state,
                    }));
                    state.owned.agent_store.write().restore_agent(agent.clone());
                    state
                        .owned
                        .prompt_state_owner
                        .submit_prepared_prompt(
                            &room,
                            PromptQueueItem::new(
                                "p-queued-ul",
                                "att-queued-ul",
                                agent.id(),
                                "queued while usage-limited",
                                PromptStatus::Queued,
                            ),
                            true,
                        )
                        .unwrap();
                    append_urgent_message(&state, room.id(), agent.id(), "occ-ul", true, now);
                }
                Case::OwnerStoppedWithDeferredWakeAfter35RoomTurns => {
                    let Outcome::Task(stopped_task) = state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Begin {
                            owner: owner.clone(),
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-stopped".into(),
                            run: None,
                            now,
                        })
                        .unwrap()
                    else {
                        panic!("expected task");
                    };
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::CancelTask {
                            task: stopped_task.task_id,
                            owner: owner.clone(),
                            revision: stopped_task.revision,
                        })
                        .unwrap();
                    let seq = append_urgent_message(
                        &state,
                        room.id(),
                        agent.id(),
                        "occ-stopped-defer",
                        true,
                        now + 2,
                    );
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Defer {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            now: now + 3,
                        })
                        .unwrap();
                    // Push 35 finished turns from another peer in the same Room so the stopped
                    // task scrolls past VISIBLE_FINISHED_TASKS (32).
                    let peer = AgentInstance::new(
                        "worker-busy-peer",
                        "ref-busy-peer",
                        room.id(),
                        Some("Peer".into()),
                        "codex",
                        None,
                        None,
                        None,
                        GridPosition::new(2, 0, 1, 1),
                    );
                    state.owned.agent_store.write().restore_agent(peer.clone());
                    for turn in 0..35u64 {
                        let p = format!("p-peer-{turn}");
                        state
                            .owned
                            .durable_state_store
                            .agent_lifecycle(Operation::Begin {
                                owner: owner.clone(),
                                room: room.id().into(),
                                agent: peer.id().into(),
                                prompt: p.clone(),
                                run: None,
                                now: now + 10 + turn * 2,
                            })
                            .unwrap();
                        state
                            .owned
                            .durable_state_store
                            .agent_lifecycle(Operation::Settle {
                                room: room.id().into(),
                                agent: peer.id().into(),
                                prompt: p,
                                run: format!("run-peer-{turn}"),
                                has_answer: true,
                                cancelled: false,
                                now: now + 11 + turn * 2,
                            })
                            .unwrap();
                    }
                }
                Case::OwnerStoppedWithSubmittingSteer => {
                    let Outcome::Task(stopped_task) = state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Begin {
                            owner: owner.clone(),
                            room: room.id().into(),
                            agent: agent.id().into(),
                            prompt: "p-turn-stop".into(),
                            run: Some("run-turn-stop".into()),
                            now,
                        })
                        .unwrap()
                    else {
                        panic!("expected task");
                    };
                    let seq = append_urgent_message(
                        &state,
                        room.id(),
                        agent.id(),
                        "occ-steer-stop",
                        true,
                        now + 1,
                    );
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::TryAttempt {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            prompt: "p-steer-stop".into(),
                            target: Some("p-turn-stop".into()),
                            run: Some("run-turn-stop".into()),
                            now: now + 2,
                            work: None,
                            through: seq,
                        })
                        .unwrap();
                    let current_epoch = state.owned.provider_store.structured_submit_epoch();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::BindSubmission {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            prompt: "p-steer-stop".into(),
                            target: Some("p-turn-stop".into()),
                            run: "run-turn-stop".into(),
                            submit_epoch: current_epoch,
                            before_send: true,
                            now: now + 3,
                        })
                        .unwrap();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::CancelTask {
                            task: stopped_task.task_id,
                            owner: owner.clone(),
                            revision: stopped_task.revision,
                        })
                        .unwrap();
                }
                Case::FailedWithSubmittingSteer => {
                    let seq = append_urgent_message(
                        &state,
                        room.id(),
                        agent.id(),
                        "occ-steer-err",
                        true,
                        now + 1,
                    );
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::TryAttempt {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            prompt: "p-steer-err".into(),
                            target: Some("p-turn-err".into()),
                            run: Some("run-turn-err".into()),
                            now: now + 2,
                            work: None,
                            through: seq,
                        })
                        .unwrap();
                    let current_epoch = state.owned.provider_store.structured_submit_epoch();
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::BindSubmission {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            prompt: "p-steer-err".into(),
                            target: Some("p-turn-err".into()),
                            run: "run-turn-err".into(),
                            submit_epoch: current_epoch,
                            before_send: true,
                            now: now + 3,
                        })
                        .unwrap();
                    agent.set_state(AgentState::Error);
                    state.owned.agent_store.write().restore_agent(agent.clone());
                }
                Case::PreRestartSubmittingInbox => {
                    let seq = append_urgent_message(
                        &state,
                        room.id(),
                        agent.id(),
                        "occ-sub-restart",
                        true,
                        now + 1,
                    );
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::TryAttempt {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            prompt: "p-sub-restart".into(),
                            target: None,
                            run: None,
                            now: now + 2,
                            work: None,
                            through: seq,
                        })
                        .unwrap();
                    let stale_epoch = state
                        .owned
                        .provider_store
                        .structured_submit_epoch()
                        .wrapping_add(1);
                    state
                        .owned
                        .durable_state_store
                        .agent_lifecycle(Operation::BindSubmission {
                            room: room.id().into(),
                            agent: agent.id().into(),
                            sequence: seq,
                            prompt: "p-sub-restart".into(),
                            target: None,
                            run: "run-before-restart".into(),
                            submit_epoch: stale_epoch,
                            before_send: true,
                            now: now + 3,
                        })
                        .unwrap();
                }
            }

            let snap = state.owned.session_snapshot(room.id()).unwrap();
            let current_agent = snap
                .agents()
                .iter()
                .find(|candidate| candidate.id() == agent.id())
                .expect("target agent in snapshot");
            // 1. Room list
            let room_row = room_list_agent_activity_summary(&snap, current_agent, &owner);
            assert_eq!(
                (
                    room_row.working,
                    room_row.error,
                    room_row.waiting,
                    room_row.unread_idle_output
                ),
                (
                    expected.room_working,
                    expected.room_error,
                    expected.room_waiting,
                    expected.room_unread
                ),
                "Room list mismatch for '{label}' (as_assistant={as_assistant})"
            );

            // 2. Room totals
            let totals = room_list_session_activity_summary(&snap, &owner);
            assert_eq!(
                (
                    totals.working_agent_count,
                    totals.error_agent_count,
                    totals.waiting_agent_count,
                    totals.unread_idle_agent_count
                ),
                (
                    usize::from(expected.room_working),
                    usize::from(expected.room_error),
                    usize::from(expected.room_waiting),
                    usize::from(expected.room_unread)
                ),
                "Room totals mismatch for '{label}' (as_assistant={as_assistant})"
            );

            // 3. Pane (including explicit `pane.waiting`)
            let pane_map = state.agent_activity_for_session_with_unread(&snap, Some(&owner));
            let pane = pane_map.get(agent.id()).expect("target agent in pane");
            assert_eq!(
                (pane.status.clone(), pane.waiting, pane.unread_idle_output),
                (
                    expected.pane_status.clone(),
                    expected.pane_waiting,
                    expected.pane_unread
                ),
                "Pane mismatch for '{label}' (as_assistant={as_assistant})"
            );

            // 4. Assistants view
            if as_assistant {
                let asst = assistant_view_of(&snap, "local")
                    .expect("assistant view")
                    .activity;
                assert_eq!(
                    asst, expected.assistant,
                    "Assistant view mismatch for '{label}'"
                );
            }
            if matches!(case, Case::OwnerStoppedWithDeferredWakeAfter35RoomTurns) {
                assert!(
                    !snap
                        .agent_tasks()
                        .iter()
                        .any(|t| t.agent_id == agent.id() && t.state == ExecutionState::Cancelled),
                    "stopped task must have scrolled past the 32-task Room cap"
                );
            }
            if let Some(mut rx) = awaited_rx {
                let _ = state
                    .owned
                    .agent_run_waiters
                    .abandon("remote-worker-alpha", &mut rx);
            }
            if let Some((mut child, domain)) = held_child {
                domain.clear_frozen_for_test(child.id());
                let _ = child.kill();
                let _ = child.wait();
                drop(domain);
            }
        }
    }
}

/// Row 2448 regression: a fresh pending urgent message sent to an idle agent
/// must project as `Working` immediately (never flashing `Waiting` between `Operation::Send` and
/// `Operation::TryAttempt`), while a non-message wake stays `Waiting`.
#[tokio::test]
async fn row2448_urgent_message_to_idle_agent_is_working_immediately_without_waiting_flash() {
    use crate::durable_state::agent_lifecycle::InboxEvent;
    use crate::runtime::room_list_activity::room_list_agent_activity_summary;

    let state = crate::test_support::allocation::runtime_with_rooms(1);
    let room = state.owned.session_store.list_all_sessions().pop().unwrap();
    let owner = room.owner_user_id().to_owned();
    let agent = state
        .owned
        .agent_store
        .get_session_agents(room.id())
        .pop()
        .unwrap();
    let now = crate::session::unix_epoch_ms();
    let urgent = InboxEvent {
        sequence: 0,
        room_id: room.id().to_owned(),
        agent_id: agent.id().to_owned(),
        source_id: "peer-sender".to_owned(),
        occurrence_id: "urgent-cold-wake-1".to_owned(),
        kind: "message".to_owned(),
        payload: serde_json::json!({ "message": "start now", "sender_agent_id": "peer-sender" }),
        urgent: true,
        reply_requested: false,
        state: "pending".to_owned(),
        prompt_id: None,
        target_prompt_id: None,
        provider_run_id: None,
        arrived_at_ms: Some(now),
        attempted_at_ms: None,
        submit_epoch: None,
        resumed_at_ms: None,
    };
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(urgent))
        .expect("record fresh urgent message");

    let snap = state.session_snapshot(room.id()).await.expect("snapshot");
    let current_agent = snap
        .agents()
        .iter()
        .find(|candidate| candidate.id() == agent.id())
        .expect("agent");
    let row = room_list_agent_activity_summary(&snap, current_agent, &owner);
    assert!(
        row.working && !row.waiting,
        "fresh pending urgent message to idle agent must project Working without Waiting flash, got working={} waiting={}",
        row.working,
        row.waiting
    );
}

/// Row 2448 regression: `session_snapshot` must read `agent_inbox` and
/// `agent_wakes` in ONE single SQLite read step so an atomic `settle_process_exit` (flipping a
/// detached process wake `running -> exited` and inserting its `pending` inbox event) can never
/// be torn across two separate reads and briefly drop the agent to `done`/`Inactive`.
#[tokio::test]
async fn row2448_detached_process_wake_and_inbox_snapshot_are_atomic() {
    use crate::durable_state::agent_lifecycle::{AgentWake, Outcome};
    use crate::runtime::room_list_activity::room_list_agent_activity_summary;

    let state = crate::test_support::allocation::runtime_with_rooms(1);
    let room = state.owned.session_store.list_all_sessions().pop().unwrap();
    let owner = room.owner_user_id().to_owned();
    let agent = state
        .owned
        .agent_store
        .get_session_agents(room.id())
        .pop()
        .unwrap();
    let now = crate::session::unix_epoch_ms();
    let Outcome::Task(task) = state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: owner.clone(),
            room: room.id().into(),
            agent: agent.id().into(),
            prompt: "p-detached-proc".into(),
            run: None,
            now,
        })
        .expect("begin task")
    else {
        panic!("expected task");
    };
    let wake: AgentWake = serde_json::from_value(serde_json::json!({
        "id": "wake-proc-detached-1",
        "task_id": task.task_id,
        "room_id": room.id(),
        "agent_id": agent.id(),
        "registration_id": "completion-wake-proc-detached-1",
        "kind": "process",
        "label": "detached-worker",
        "state": "starting",
        "created_at_ms": now,
        "verified_at_ms": now,
        "next_due_ms": null,
        "interval_ms": null,
        "command": ["sleep", "30"],
        "match_text": null,
        "matched_at_ms": null,
        "pid": 999999,
        "exit_code": null,
        "fire_count": 0,
        "missed_fires": 0,
        "last_fired_at_ms": null,
        "last_sequence": null,
        "last_delivery": null,
        "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null,
        "alerted_sequence": null
    }))
    .expect("parse AgentWake");
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: "p-detached-proc".into(),
            wake: Box::new(wake),
        })
        .expect("arm detached process wake");
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: room.id().into(),
            agent: agent.id().into(),
            prompt: "p-detached-proc".into(),
            run: "run-detached-proc".into(),
            has_answer: true,
            cancelled: false,
            now: now + 1,
        })
        .expect("settle turn leaving detached process wake running");

    let before_atomic = state.owned.durable_state_store.last_read_order();
    let (_inbox, wakes) = state
        .owned
        .room_inbox_and_wakes_snapshot_of(room.id(), now + 2)
        .expect("atomic inbox+wakes snapshot");
    let after_atomic = state.owned.durable_state_store.last_read_order();
    assert_eq!(
        after_atomic.saturating_sub(before_atomic),
        1,
        "room_inbox_and_wakes_snapshot_of must read agent_inbox and agent_wakes in exactly 1 SQLite lock/transaction"
    );
    assert!(
        wakes.iter().any(|w| w.id == "wake-proc-detached-1"),
        "atomic snapshot must include the armed detached process wake"
    );

    let snap = state.session_snapshot(room.id()).await.expect("snapshot");
    let current_agent = snap
        .agents()
        .iter()
        .find(|candidate| candidate.id() == agent.id())
        .expect("agent");
    let row = room_list_agent_activity_summary(&snap, current_agent, &owner);
    assert!(
        row.waiting && !row.working,
        "detached running process wake must project Waiting"
    );
}
