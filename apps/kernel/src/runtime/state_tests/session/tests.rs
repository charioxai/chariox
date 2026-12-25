use crate::durable_state::agent_lifecycle::{AgentWake, Operation};
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind, RuntimeInteractionLevel,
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
