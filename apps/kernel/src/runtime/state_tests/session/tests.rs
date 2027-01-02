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
        for_a_guest: false,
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
        for_a_guest: false,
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
        for_a_guest: false,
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
