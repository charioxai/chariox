// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2760: a lane's question raised while its assistant's turn is ending or between turns
//! waits for the assistant's next turn and wakes it, instead of jumping over the assistant to
//! the person. Only person-only decisions (payments, Vault/secrets), outside/visitor agents,
//! or decisions the assistant itself passes go straight to the person.
use super::*;
use crate::runtime::state::decision_holder::DecisionHolder;

impl Tree {
    /// Finishes `agent`'s active turn normally (`ExecutionState::Done`) in the same order as
    /// `provider_prompt_settlement_runtime`: settle task, clear active prompt, finish settlement,
    /// then wait for any spawned inbox delivery to settle. Returns the ended prompt id.
    async fn finish_done_turn(&self, agent: &str) -> String {
        let (settlement, prompt) = self.settle_turn(agent, true, false);
        let ended = prompt.id().to_owned();
        let run = self
            .runtime
            .owned
            .provider_store
            .get_run_for_agent(&self.room, agent)
            .unwrap();
        self.runtime
            .owned
            .complete_local_prompt_without_advance(&self.room, agent, Some(run.id()))
            .unwrap();
        self.runtime
            .finish_agent_task_settlement(Some(settlement), &prompt)
            .await
            .unwrap();
        self.runtime
            .in_flight_inbox_deliveries
            .wait_until_idle()
            .await;
        ended
    }
}

/// Exact race between "turn ends" and "next turn": the assistant's turn is settling (holding its
/// provider lane), so the lane's question lands as a pending `child_decision` event. When the
/// ending turn settles `Done`, the question must stay with the assistant and wake its next turn,
/// not expire its event and jump to the person.
#[tokio::test]
async fn a_question_raised_while_the_assistants_turn_is_settling_waits_for_and_wakes_its_next_turn()
{
    let t = tree(
        "row2760-settling-done",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Required,
    )
    .await;
    let run_id = t
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&t.room, &t.g)
        .unwrap()
        .id()
        .to_owned();
    let lane = t.runtime.provider_runtime_lanes.acquire(&run_id).await;
    let mut answer = t.raise(permission("perm-settling-done", &t.c)).await;
    assert_eq!(
        t.holder("perm-settling-done"),
        DecisionHolder::Agent(t.g.clone())
    );
    assert_eq!(t.decision_events(&t.g)[0].state, "pending");

    let (settlement, prompt) = t.settle_turn(&t.g, true, false);
    let ended = prompt.id().to_owned();
    t.runtime
        .owned
        .complete_local_prompt_without_advance(&t.room, &t.g, Some(&run_id))
        .unwrap();
    t.runtime
        .finish_agent_task_settlement(Some(settlement), &prompt)
        .await
        .unwrap();
    drop(lane);
    t.runtime.in_flight_inbox_deliveries.wait_until_idle().await;

    assert_eq!(
        t.holder("perm-settling-done"),
        DecisionHolder::Agent(t.g.clone()),
        "a question waiting on a settling Done turn must not jump over the assistant to the person"
    );
    assert_eq!(t.needs().1, 0, "the person must not be asked");
    let next = t
        .session()
        .active_prompt_for_agent(&t.g)
        .expect("the pending question wakes the assistant's next turn")
        .id()
        .to_owned();
    assert_ne!(next, ended, "the question starts a fresh next turn");
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.g, "perm-settling-done", "allow")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );
}

/// A lane's question steered into an assistant's turn just before that turn completes `Done`
/// never got a turn of its own: it must stay with the assistant and wake its next turn instead
/// of jumping over it to the person. If the assistant also ends that dedicated next turn without
/// answering or passing, it moves up so the lane does not hang forever.
#[tokio::test]
async fn a_question_steered_into_the_assistants_ending_turn_waits_for_and_wakes_its_next_turn() {
    let t = tree(
        "row2760-steered-done",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Required,
    )
    .await;
    let mut answer = t.raise(permission("perm-steered-done", &t.c)).await;
    assert_eq!(
        t.holder("perm-steered-done"),
        DecisionHolder::Agent(t.g.clone())
    );

    let ended = t.finish_done_turn(&t.g).await;

    assert_eq!(
        t.holder("perm-steered-done"),
        DecisionHolder::Agent(t.g.clone()),
        "a question steered into an ending Done turn must wait for the assistant's next turn"
    );
    assert_eq!(t.needs().1, 0, "the person must not be asked");
    let next = t
        .session()
        .active_prompt_for_agent(&t.g)
        .expect("the re-queued question wakes the assistant's next turn")
        .id()
        .to_owned();
    assert_ne!(next, ended, "a dedicated next turn runs for the question");
    assert!(answer.try_recv().is_err(), "the lane still waits");

    // Answering in the next turn resolves the lane's question cleanly.
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.g, "perm-steered-done", "allow")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );
}

/// Boundedness: once the assistant wakes in its dedicated next turn for a re-queued question,
/// ending that dedicated turn without answering or passing moves it up instead of looping.
#[tokio::test]
async fn ending_the_dedicated_next_turn_without_answering_moves_the_question_up() {
    let t = tree(
        "row2760-dedicated-done-no-loop",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Required,
    )
    .await;
    let _answer = t.raise(permission("perm-no-loop", &t.c)).await;

    let first = t.finish_done_turn(&t.g).await;
    assert_eq!(t.holder("perm-no-loop"), DecisionHolder::Agent(t.g.clone()));
    let second = t.finish_done_turn(&t.g).await;
    assert_ne!(second, first);

    assert_eq!(
        t.holder("perm-no-loop"),
        DecisionHolder::User,
        "ignoring the dedicated wake turn hands the question up instead of looping"
    );
    assert_eq!(t.needs().1, 1);
}

/// Between "turn ends" and "next turn": both ancestors finished their turns normally (`Done`),
/// so no turn is running when the lane calls `request_popup(wait: false)`. The question must
/// stay with the assistant and wake its next turn, not jump straight to the person.
#[tokio::test]
async fn a_question_asked_without_waiting_between_turns_waits_for_and_wakes_the_assistant() {
    let t = tree(
        "row2760-async-between-turns",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let ended_p = t.finish_done_turn(&t.p).await;
    let _ended_g = t.finish_done_turn(&t.g).await;
    assert!(t.session().active_prompt_for_agent(&t.p).is_none());
    assert!(t.session().active_prompt_for_agent(&t.g).is_none());

    let id = t.ask_through_popup(&t.c).await;
    t.runtime.in_flight_inbox_deliveries.wait_until_idle().await;

    assert_eq!(
        t.holder(&id),
        DecisionHolder::Agent(t.p.clone()),
        "an idle assistant between turns must still receive its lane's question"
    );
    assert_eq!(t.needs().1, 0, "the person must not be asked");
    assert_eq!(t.decision_events(&t.p).len(), 1, "the assistant is told");
    let next = t
        .session()
        .active_prompt_for_agent(&t.p)
        .expect("the question wakes the idle assistant's next turn")
        .id()
        .to_owned();
    assert_ne!(next, ended_p);
}

/// A sub-assistant (`p`, under `g`) finishing a normal `Done` turn also runs `record_child_finished`:
/// that publication path must not rip away an unseen `child_decision` meant for `p`'s next turn.
#[tokio::test]
async fn a_sub_assistant_finishing_done_keeps_its_unseen_child_decision_for_its_next_turn() {
    let t = tree(
        "row2760-sub-assistant-done",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let run_id = t
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&t.room, &t.p)
        .unwrap()
        .id()
        .to_owned();
    let lane = t.runtime.provider_runtime_lanes.acquire(&run_id).await;
    let _answer = t.raise(permission("perm-sub-done", &t.c)).await;
    assert_eq!(
        t.holder("perm-sub-done"),
        DecisionHolder::Agent(t.p.clone())
    );

    let (settlement, prompt) = t.settle_turn(&t.p, true, false);
    t.runtime
        .owned
        .complete_local_prompt_without_advance(&t.room, &t.p, Some(&run_id))
        .unwrap();
    t.runtime
        .finish_agent_task_settlement(Some(settlement), &prompt)
        .await
        .unwrap();
    drop(lane);
    t.runtime.in_flight_inbox_deliveries.wait_until_idle().await;

    assert_eq!(
        t.holder("perm-sub-done"),
        DecisionHolder::Agent(t.p.clone()),
        "record_child_finished for a Done sub-assistant must not take its pending decision away"
    );
    assert!(
        t.decision_events(&t.g).is_empty(),
        "the grandparent must not steal a decision waiting for p's next turn"
    );
    assert_eq!(t.needs().1, 0);
}

/// Between turns, the person still directly receives only what only a person may answer
/// (payments, Vault/secrets, outside/visitor agents), plus whatever the assistant explicitly passes.
#[tokio::test]
async fn only_person_only_visitor_or_passed_questions_reach_the_person_between_turns() {
    let t = tree(
        "row2760-person-only-exceptions",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Required,
    )
    .await;
    // Spawn the visitor sub-agent while `g` still has a running turn (`spawn_agent` requires the
    // parent agent to have an active Chariox turn); its question is raised after `g` ends below.
    let visitor = {
        let mut app = t.app.lock().await;
        let mut request = crate::agent::CreateAgentRequest::new(&t.room, "dev-stub")
            .with_alias("visitor")
            .with_parent_agent_id(&t.g);
        request.answers_visitor = true;
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(request)
            .unwrap();
        crate::test_support::admit_room_test_turn(&mut app, &t.room, agent.id());
        agent.id().to_owned()
    };
    let _ended = t.finish_done_turn(&t.g).await;
    assert!(t.session().active_prompt_for_agent(&t.g).is_none());

    // 1. Payment goes straight to the person.
    let payment = RuntimeInteraction::new(
        "vault-card-row2760",
        &t.c,
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Critical,
        Some("Use payment card".into()),
        "Approve payment?",
        vec![RuntimeInteractionChoice::new(
            "allow",
            "Allow once",
            "allow",
            None,
        )],
        None,
        None,
        None,
    );
    let _payment_rx = t.raise(payment).await;
    assert_eq!(t.holder("vault-card-row2760"), DecisionHolder::User);
    t.runtime
        .owned
        .resolve_runtime_interaction(
            &t.room,
            "vault-card-row2760",
            "allow",
            None,
            Some("local"),
            false,
        )
        .unwrap();

    // 2. Vault / secret request goes straight to the person.
    let secret = RuntimeInteraction::new(
        "secret-row2760",
        &t.c,
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Warning,
        Some("Token".into()),
        "Enter the token",
        vec![RuntimeInteractionChoice::new(
            "cancel", "Cancel", "cancel", None,
        )],
        Some(RuntimeInteractionCustomChoice::secret(
            "secret",
            "Token",
            None,
            Some(1),
            Some(80),
        )),
        None,
        None,
    );
    let _secret_rx = t.raise(secret).await;
    assert_eq!(t.holder("secret-row2760"), DecisionHolder::User);
    t.runtime
        .owned
        .resolve_runtime_interaction(
            &t.room,
            "secret-row2760",
            "cancel",
            None,
            Some("local"),
            false,
        )
        .unwrap();

    // 3. Outside/visitor agent goes straight to the person.
    let _visitor_rx = t.raise(permission("perm-visitor-row2760", &visitor)).await;
    assert_eq!(t.holder("perm-visitor-row2760"), DecisionHolder::User);

    // 4. An ordinary question stays with the idle assistant until the assistant passes it.
    let _ordinary_rx = t.raise(permission("perm-pass-row2760", &t.c)).await;
    assert_eq!(
        t.holder("perm-pass-row2760"),
        DecisionHolder::Agent(t.g.clone())
    );
    assert_eq!(
        t.runtime
            .pass_child_decision(&t.room, &t.g, "perm-pass-row2760")
            .await
            .unwrap(),
        ChildDecisionStatus::Passed
    );
    assert_eq!(t.holder("perm-pass-row2760"), DecisionHolder::User);
}

/// If recording the replacement `child_decision` fails after `hand_decision_to` already raised
/// the tenure, retrying settlement without a restart must find the missing event for the raised
/// tenure, insert the deferred replacement, close the old steered event, and wake the assistant.
#[tokio::test]
async fn a_failed_replacement_insert_after_tenure_bump_recovers_on_retry_without_restart() {
    use crate::durable_state::agent_lifecycle::faults::TestFaultDir;

    let faults = crate::test_support::TestTempDir::new("row2760-occur-fail");
    let t = {
        let _guard = TestFaultDir::set(faults.path());
        tree(
            "row2760-occur-fail-retry",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Required,
        )
        .await
    };
    let mut answer = t.raise(permission("perm-occur-retry", &t.c)).await;
    assert_eq!(
        t.holder("perm-occur-retry"),
        DecisionHolder::Agent(t.g.clone())
    );
    let (settlement, prompt) = t.settle_turn(&t.g, true, false);
    let ended = prompt.id().to_owned();
    let run_id = t
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&t.room, &t.g)
        .unwrap()
        .id()
        .to_owned();
    t.runtime
        .owned
        .complete_local_prompt_without_advance(&t.room, &t.g, Some(&run_id))
        .unwrap();

    // Fail `agent_lifecycle` (`Operation::Occur`) after `record_decision_holder` raises tenure to 1.
    std::fs::write(faults.path().join("writer-fail"), "1").unwrap();
    let failed = t
        .runtime
        .finish_agent_task_settlement(Some(settlement.clone()), &prompt)
        .await;
    assert!(failed.is_err(), "Occur must fail while writer-fail is set");
    assert_eq!(
        t.runtime
            .owned
            .durable_state_store
            .decision_holder("perm-occur-retry")
            .unwrap()
            .unwrap()
            .tenure,
        1,
        "tenure was raised before Occur failed"
    );
    assert_eq!(
        t.decision_events(&t.g).len(),
        1,
        "no tenure-1 replacement event exists yet after the failed Occur"
    );

    // Clear the transient fault and retry settlement without restarting the kernel.
    std::fs::remove_file(faults.path().join("writer-fail")).unwrap();
    t.runtime
        .finish_agent_task_settlement(Some(settlement), &prompt)
        .await
        .unwrap();
    t.runtime.in_flight_inbox_deliveries.wait_until_idle().await;

    assert_eq!(
        t.holder("perm-occur-retry"),
        DecisionHolder::Agent(t.g.clone()),
        "retry must keep the assistant as holder instead of stranding or escalating"
    );
    assert_eq!(t.needs().1, 0);
    let events = t.decision_events(&t.g);
    assert_eq!(
        events.len(),
        2,
        "retry created the tenure-1 event: {events:?}"
    );
    assert_eq!(events[0].state, "handled", "old steered event is closed");
    assert!(
        events[1].attempted_at_ms.is_some(),
        "replacement event is deferred from its first write"
    );
    let next = t
        .session()
        .active_prompt_for_agent(&t.g)
        .expect("retry wakes the assistant's next turn")
        .id()
        .to_owned();
    assert_ne!(next, ended);
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.g, "perm-occur-retry", "allow")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );
}

/// The replacement `child_decision` row is pending and deferred (`attempted_at_ms.is_some()`) from
/// its first visible write: a deliverer running while the old turn's active prompt is still present
/// cannot steer it or fail a follow-up `Defer`, and once the turn clears, idle delivery wakes the
/// assistant's dedicated next turn.
#[tokio::test]
async fn a_concurrent_deliverer_sees_only_the_deferred_replacement_and_cannot_steer_it() {
    let t = tree(
        "row2760-concurrent-defer",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Required,
    )
    .await;
    let mut answer = t.raise(permission("perm-concurrent-defer", &t.c)).await;
    let (settlement, prompt) = t.settle_turn(&t.g, true, false);
    let ended = prompt.id().to_owned();

    // Keep the ended prompt active during settlement to simulate a deliverer racing before clear.
    t.runtime
        .finish_agent_task_settlement(Some(settlement), &prompt)
        .await
        .unwrap();
    t.runtime.in_flight_inbox_deliveries.wait_until_idle().await;
    t.runtime
        .deliver_agent_inbox_for_test(&t.room, &t.g)
        .await
        .unwrap();

    assert_eq!(
        t.holder("perm-concurrent-defer"),
        DecisionHolder::Agent(t.g.clone())
    );
    assert!(
        t.runtime
            .owned
            .durable_state_store
            .agent_urgent_delivery_front(&t.room, &t.g)
            .unwrap()
            .is_none(),
        "a deferred replacement must never be eligible for steering into the ending turn"
    );
    let events = t.decision_events(&t.g);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0].state, "handled");
    assert_eq!(events[1].state, "pending");
    assert!(
        events[1].attempted_at_ms.is_some(),
        "replacement is deferred from its first visible write"
    );

    // Once the ending turn clears, idle delivery starts the assistant's dedicated next turn.
    let run_id = t
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&t.room, &t.g)
        .unwrap()
        .id()
        .to_owned();
    t.runtime
        .owned
        .complete_local_prompt_without_advance(&t.room, &t.g, Some(&run_id))
        .unwrap();
    t.runtime
        .deliver_agent_inbox_for_test(&t.room, &t.g)
        .await
        .unwrap();
    let next = t
        .session()
        .active_prompt_for_agent(&t.g)
        .expect("idle delivery wakes the assistant's next turn")
        .id()
        .to_owned();
    assert_ne!(next, ended);
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.g, "perm-concurrent-defer", "allow")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );
}

/// An async question is registered at tenure 0 before `InteractionWakeDriver::arm` calls
/// `hand_on_decision_at_raise` (which raises tenure to 1 and records the event). A concurrent
/// `Done` settlement on the assistant between those two steps must not treat tenure 0 as a
/// missing-event retry and insert an orphaned tenure-0 occurrence alongside tenure 1.
#[tokio::test]
async fn an_unhanded_async_question_at_tenure_zero_is_not_duplicated_by_concurrent_done_settlement()
{
    let t = tree(
        "row2760-async-tenure0-race",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let child_task = t.begin_task(&t.c);
    let interaction = permission("ask-tenure0-race", &t.c)
        .with_question_reply(RuntimeInteractionCustomChoice::new(
            "text",
            "Answer",
            None,
            Some(1),
            Some(2000),
        ))
        .with_asking_task_id(child_task.task_id.clone())
        .with_card_type("Question");
    let now = crate::session::unix_epoch_ms();
    let wake = crate::durable_state::agent_lifecycle::AgentWake {
        id: "ask-tenure0-race".into(),
        task_id: child_task.task_id.clone(),
        room_id: t.room.clone(),
        agent_id: t.c.clone(),
        registration_id: "completion-ask-tenure0-race".into(),
        kind: "interaction".into(),
        label: "Question awaiting an answer".into(),
        state: "starting".into(),
        created_at_ms: now,
        verified_at_ms: None,
        next_due_ms: None,
        interval_ms: None,
        command: Vec::new(),
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        summary: String::new(),
        detail: serde_json::to_value(&interaction).unwrap(),
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
        for_a_guest: false,
    };
    t.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::ArmWake {
            task: child_task.task_id,
            prompt: child_task.prompt_id,
            wake: Box::new(wake),
        })
        .unwrap();
    let (tx, _rx) = tokio::sync::oneshot::channel();
    t.runtime
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("Question"),
                interaction,
            ),
            &t.room,
            tx,
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        t.holder("ask-tenure0-race"),
        DecisionHolder::Agent(t.p.clone())
    );
    assert!(t.decision_events(&t.p).is_empty());

    // Concurrent `Done` settles on `p` while `arm()` is paused before `hand_on_decision_at_raise`.
    let _ended = t.finish_done_turn(&t.p).await;
    assert!(
        t.decision_events(&t.p).is_empty(),
        "concurrent Done must skip missing-event recovery for an unhanded async tenure-0 question"
    );

    // Resuming `arm()` calls `hand_on_decision_at_raise`, bumping tenure 0 -> 1 and inserting once.
    t.runtime
        .owned
        .hand_on_decision_at_raise(&t.room, "ask-tenure0-race")
        .unwrap();
    let events = t.decision_events(&t.p);
    assert_eq!(
        events.len(),
        1,
        "only the tenure-1 event should exist, with no orphaned tenure-0 duplicate: {events:?}"
    );
    assert_eq!(events[0].state, "pending");

    // Answering closes the single event and leaves zero pending occurrences behind.
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.p, "ask-tenure0-race", "allow")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    let after = t.decision_events(&t.p);
    assert_eq!(after.len(), 1, "{after:?}");
    assert_ne!(after[0].state, "pending");
}

/// A crash after `hand_decision_to` persists a raised tenure (`:498` in requeue or `:1022` in
/// initial arm) but before `Operation::Occur` commits leaves a positive tenure with no inbox
/// event. On restart, `InteractionWakeDriver::recover -> arm` must repair the missing occurrence
/// deferred, close any stale previous-tenure occurrence, and leave a pending row that wakes the
/// assistant without needing a second `Done`.
#[tokio::test]
async fn a_restart_after_tenure_bump_before_occur_repairs_the_missing_event_without_a_second_done()
{
    use crate::durable_state::agent_lifecycle::{faults::TestFaultDir, AgentWake};

    // Case 1: crash after `:498` (requeue raises tenure 1 -> 2) before `:502` (`Occur`), then restart.
    let faults1 = crate::test_support::TestTempDir::new("row2760-restart-missing-requeue");
    let t1 = {
        let _guard = TestFaultDir::set(faults1.path());
        tree(
            "row2760-restart-missing-requeue",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        )
        .await
    };
    let wake1 = t1.ask_without_waiting(&t1.c, "ask-crash-requeue");
    t1.runtime
        .deliver_agent_inbox_for_test(&t1.room, &t1.p)
        .await
        .unwrap();
    let (settlement, prompt) = t1.settle_turn(&t1.p, true, false);
    let ended = prompt.id().to_owned();
    let run_id = t1
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&t1.room, &t1.p)
        .unwrap()
        .id()
        .to_owned();
    t1.runtime
        .owned
        .complete_local_prompt_without_advance(&t1.room, &t1.p, Some(&run_id))
        .unwrap();

    std::fs::write(faults1.path().join("writer-fail"), "1").unwrap();
    let failed = t1
        .runtime
        .finish_agent_task_settlement(Some(settlement), &prompt)
        .await;
    assert!(failed.is_err(), "Occur must fail while writer-fail is set");
    assert_eq!(
        t1.runtime
            .owned
            .durable_state_store
            .decision_holder("ask-crash-requeue")
            .unwrap()
            .unwrap()
            .tenure,
        2
    );
    assert_eq!(t1.decision_events(&t1.p).len(), 1);

    // Kernel restarts (no second Done): recover -> arm restores tenure 2 and repairs the missing row.
    std::fs::remove_file(faults1.path().join("writer-fail")).unwrap();
    t1.restart_with(&wake1);
    let events = t1.decision_events(&t1.p);
    assert_eq!(
        events.len(),
        2,
        "restart must insert the missing tenure-2 event: {events:?}"
    );
    assert_eq!(events[0].state, "handled", "stale tenure-1 event is closed");
    assert_eq!(events[1].state, "pending");
    assert!(
        events[1].attempted_at_ms.is_some(),
        "repaired event is deferred from steering"
    );
    assert!(
        t1.runtime
            .owned
            .durable_state_store
            .agent_pending_inbox_recipients()
            .unwrap()
            .contains(&(t1.room.clone(), t1.p.clone())),
        "repaired pending row is visible to startup/idle inbox delivery"
    );
    t1.runtime
        .deliver_agent_inbox_for_test(&t1.room, &t1.p)
        .await
        .unwrap();
    let next = t1
        .session()
        .active_prompt_for_agent(&t1.p)
        .expect("idle delivery wakes the assistant without a second Done")
        .id()
        .to_owned();
    assert_ne!(next, ended);
    assert_eq!(
        t1.runtime
            .answer_child_decision(&t1.room, &t1.p, "ask-crash-requeue", "allow")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );

    // Case 2: crash after `:1022` (initial hand_on_decision_at_raise raises tenure 0 -> 1) before `:1026`, then restart.
    let faults2 = crate::test_support::TestTempDir::new("row2760-restart-missing-arm");
    let t2 = {
        let _guard = TestFaultDir::set(faults2.path());
        tree(
            "row2760-restart-missing-arm",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        )
        .await
    };
    let _ended2 = t2.finish_done_turn(&t2.p).await;
    let c2_task = t2.begin_task(&t2.c);
    let interaction2 = permission("ask-crash-arm", &t2.c)
        .with_question_reply(RuntimeInteractionCustomChoice::new(
            "text",
            "Answer",
            None,
            Some(1),
            Some(2000),
        ))
        .with_asking_task_id(c2_task.task_id.clone())
        .with_card_type("Question");
    let now = crate::session::unix_epoch_ms();
    let wake2 = AgentWake {
        id: "ask-crash-arm".into(),
        task_id: c2_task.task_id.clone(),
        room_id: t2.room.clone(),
        agent_id: t2.c.clone(),
        registration_id: "completion-ask-crash-arm".into(),
        kind: "interaction".into(),
        label: "Question awaiting an answer".into(),
        state: "starting".into(),
        created_at_ms: now,
        verified_at_ms: None,
        next_due_ms: None,
        interval_ms: None,
        command: Vec::new(),
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        summary: String::new(),
        detail: serde_json::to_value(&interaction2).unwrap(),
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
        for_a_guest: false,
    };
    t2.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::ArmWake {
            task: c2_task.task_id.clone(),
            prompt: c2_task.prompt_id.clone(),
            wake: Box::new(wake2.clone()),
        })
        .unwrap();
    let (tx2, _rx2) = tokio::sync::oneshot::channel();
    t2.runtime
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("Question"),
                interaction2,
            ),
            &t2.room,
            tx2,
            None,
            None,
            None,
        )
        .unwrap();
    std::fs::write(faults2.path().join("writer-fail"), "1").unwrap();
    let arm_failed = t2
        .runtime
        .owned
        .hand_on_decision_at_raise(&t2.room, "ask-crash-arm");
    assert!(
        arm_failed.is_err(),
        "initial Occur must fail under writer-fail"
    );
    assert_eq!(
        t2.runtime
            .owned
            .durable_state_store
            .decision_holder("ask-crash-arm")
            .unwrap()
            .unwrap()
            .tenure,
        1
    );
    assert!(t2.decision_events(&t2.p).is_empty());

    // Restart without a second Done repairs the missing tenure-1 event and wakes `p`.
    std::fs::remove_file(faults2.path().join("writer-fail")).unwrap();
    t2.restart_with(&wake2);
    let repaired = t2.decision_events(&t2.p);
    assert_eq!(repaired.len(), 1, "{repaired:?}");
    assert_eq!(repaired[0].state, "pending");
    assert!(repaired[0].attempted_at_ms.is_some());
    assert!(t2
        .runtime
        .owned
        .durable_state_store
        .agent_pending_inbox_recipients()
        .unwrap()
        .contains(&(t2.room.clone(), t2.p.clone())));
    t2.runtime
        .deliver_agent_inbox_for_test(&t2.room, &t2.p)
        .await
        .unwrap();
    assert!(t2.session().active_prompt_for_agent(&t2.p).is_some());
}

/// Gap G3 (see `checks/v014-row2760.md`): after `Occur(N)` commits, a crash or failed Ack before
/// withdrawing earlier occurrences can leave multiple open rows (`N - 2`, `N - 1`, `N`) for the
/// same card. Live `decision_open` must mark only the current tenure open, two restarts must
/// close ALL earlier tenures (not only `N - 1`), and settlement retry on the pending branch must
/// do the same without a restart.
#[tokio::test]
async fn gap3_crash_after_new_event_before_old_withdrawal_reconciles_all_earlier_tenures() {
    let t1 = tree(
        "row2760-gap3-restart",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let wake = t1.ask_without_waiting(&t1.c, "ask-gap3-restart");
    t1.runtime
        .deliver_agent_inbox_for_test(&t1.room, &t1.p)
        .await
        .unwrap();
    // Simulate two unwithdrawn tenure bumps leaving tenure 1 (accepted), tenure 2 (accepted),
    // and tenure 3 (pending) all open for the same card.
    t1.runtime
        .owned
        .hand_decision_to(
            &t1.room,
            "ask-gap3-restart",
            &DecisionHolder::Agent(t1.p.clone()),
        )
        .unwrap();
    t1.runtime
        .owned
        .record_child_decision_event(&t1.room, "ask-gap3-restart")
        .unwrap();
    t1.runtime
        .deliver_agent_inbox_for_test(&t1.room, &t1.p)
        .await
        .unwrap();
    t1.runtime
        .owned
        .hand_decision_to(
            &t1.room,
            "ask-gap3-restart",
            &DecisionHolder::Agent(t1.p.clone()),
        )
        .unwrap();
    t1.runtime
        .owned
        .record_child_decision_event(&t1.room, "ask-gap3-restart")
        .unwrap();

    let before = t1.decision_events(&t1.p);
    assert_eq!(before.len(), 3, "{before:?}");
    assert_eq!(before[0].state, "accepted");
    assert_eq!(before[1].state, "accepted");
    assert_eq!(before[2].state, "pending");
    // Even before restart, only the current tenure (3) may report `decision_open == true`.
    assert!(!t1.runtime.decision_open(&t1.room, &before[0]));
    assert!(!t1.runtime.decision_open(&t1.room, &before[1]));
    assert!(t1.runtime.decision_open(&t1.room, &before[2]));

    // During the restart window (responder removed from `pending_interactions`, before
    // `driver.recover` re-arms), `decision_open` must still reject stale tenures using the
    // durable holder record while preserving the current occurrence.
    t1.runtime
        .owned
        .pending_interactions
        .write()
        .remove(&wake.id);
    assert!(!t1.runtime.decision_open(&t1.room, &before[0]));
    assert!(!t1.runtime.decision_open(&t1.room, &before[1]));
    assert!(t1.runtime.decision_open(&t1.room, &before[2]));

    // Two restarts must retire BOTH earlier tenures and leave exactly one open row (tenure 3).
    t1.restart_with(&wake);
    t1.restart_with(&wake);
    let after = t1.decision_events(&t1.p);
    assert_eq!(after.len(), 3, "{after:?}");
    assert_eq!(after[0].state, "handled", "stale tenure 1 must be closed");
    assert_eq!(after[1].state, "handled", "stale tenure 2 must be closed");
    assert_eq!(after[2].state, "pending", "current tenure 3 stays open");
    assert_eq!(
        after
            .iter()
            .filter(|e| !matches!(e.state.as_str(), "handled" | "expired"))
            .count(),
        1
    );

    // Retry on the pending branch (without restart) must also close ALL earlier open tenures.
    let t2 = tree(
        "row2760-gap3-retry",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Required,
    )
    .await;
    let _answer = t2.raise(permission("perm-gap3-retry", &t2.c)).await;
    t2.runtime
        .owned
        .hand_decision_to(
            &t2.room,
            "perm-gap3-retry",
            &DecisionHolder::Agent(t2.g.clone()),
        )
        .unwrap();
    t2.runtime
        .owned
        .record_child_decision_event(&t2.room, "perm-gap3-retry")
        .unwrap();
    t2.runtime
        .deliver_agent_inbox_for_test(&t2.room, &t2.g)
        .await
        .unwrap();
    t2.runtime
        .owned
        .hand_decision_to(
            &t2.room,
            "perm-gap3-retry",
            &DecisionHolder::Agent(t2.g.clone()),
        )
        .unwrap();
    t2.runtime
        .owned
        .record_child_decision_event(&t2.room, "perm-gap3-retry")
        .unwrap();
    let _ended = t2.finish_done_turn(&t2.g).await;
    let after_retry = t2.decision_events(&t2.g);
    assert_eq!(after_retry.len(), 3, "{after_retry:?}");
    assert_eq!(after_retry[0].state, "handled");
    assert_eq!(after_retry[1].state, "handled");
    assert_ne!(after_retry[2].state, "expired");
}

/// Gap G4 (see `checks/v014-row2760.md`): a crash after `hand_decision_to(..., User)` commits
/// before withdrawing the previous agent holder's inbox row leaves a stale open agent row. Two
/// restarts must close all open agent rows while keeping `DecisionHolder::User`.
#[tokio::test]
async fn gap4_restart_after_handing_to_user_before_withdrawal_closes_all_agent_rows() {
    let t = tree(
        "row2760-gap4-user",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let wake = t.ask_without_waiting(&t.c, "ask-gap4-user");
    t.runtime
        .deliver_agent_inbox_for_test(&t.room, &t.p)
        .await
        .unwrap();
    assert_eq!(t.decision_events(&t.p)[0].state, "accepted");

    // Persist handover to User without withdrawing `p`'s row (simulating crash in G4).
    t.runtime
        .owned
        .hand_decision_to(&t.room, "ask-gap4-user", &DecisionHolder::User)
        .unwrap();
    assert!(!t
        .runtime
        .decision_open(&t.room, &t.decision_events(&t.p)[0]));
    // Also before `driver.recover` runs (after `pending_interactions` is cleared on restart),
    // the durable `User` holder record must still keep `decision_open` false for `p`.
    t.runtime
        .owned
        .pending_interactions
        .write()
        .remove(&wake.id);
    assert!(!t
        .runtime
        .decision_open(&t.room, &t.decision_events(&t.p)[0]));

    t.restart_with(&wake);
    t.restart_with(&wake);
    assert_eq!(t.holder("ask-gap4-user"), DecisionHolder::User);
    assert!(
        t.decision_events(&t.p)
            .iter()
            .all(|e| matches!(e.state.as_str(), "handled" | "expired")),
        "restart with User holder must close all stale agent rows: {:?}",
        t.decision_events(&t.p)
    );
}

/// Gap G5 (see `checks/v014-row2760.md`): a crash after `hand_decision_to` moves the card from
/// `p` to `g` (tenure 2) before inserting `g`'s row or withdrawing `p`'s row must, after two
/// restarts, close `p`'s stale row and leave exactly one pending deferred row on `g`.
#[tokio::test]
async fn gap5_restart_after_handing_to_another_agent_closes_old_holder_and_inserts_new_row() {
    let t = tree(
        "row2760-gap5-handoff",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let wake = t.ask_without_waiting(&t.c, "ask-gap5-handoff");
    t.runtime
        .deliver_agent_inbox_for_test(&t.room, &t.p)
        .await
        .unwrap();
    assert_eq!(t.decision_events(&t.p)[0].state, "accepted");

    // Persist handover p -> g at tenure 2 without withdrawing p or inserting g.
    t.runtime
        .owned
        .hand_decision_to(
            &t.room,
            "ask-gap5-handoff",
            &DecisionHolder::Agent(t.g.clone()),
        )
        .unwrap();

    t.restart_with(&wake);
    t.restart_with(&wake);
    assert_eq!(
        t.holder("ask-gap5-handoff"),
        DecisionHolder::Agent(t.g.clone())
    );
    assert!(
        t.decision_events(&t.p)
            .iter()
            .all(|e| matches!(e.state.as_str(), "handled" | "expired")),
        "restart must close previous holder p's stale row: {:?}",
        t.decision_events(&t.p)
    );
    let g_events = t.decision_events(&t.g);
    assert_eq!(g_events.len(), 1, "{g_events:?}");
    assert_eq!(g_events[0].state, "pending");
    assert!(g_events[0].attempted_at_ms.is_some());
}

/// Gap G6 (see `checks/v014-row2760.md`): answering a card while an earlier-tenure stale row
/// survived a transient Ack failure must close every open occurrence of that card.
#[tokio::test]
async fn gap6_answering_closes_all_surviving_earlier_tenures_for_the_card() {
    let t = tree(
        "row2760-gap6-answer",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let _wake = t.ask_without_waiting(&t.c, "ask-gap6-answer");
    t.runtime
        .deliver_agent_inbox_for_test(&t.room, &t.p)
        .await
        .unwrap();
    t.runtime
        .owned
        .hand_decision_to(
            &t.room,
            "ask-gap6-answer",
            &DecisionHolder::Agent(t.p.clone()),
        )
        .unwrap();
    t.runtime
        .owned
        .record_child_decision_event(&t.room, "ask-gap6-answer")
        .unwrap();
    assert_eq!(t.decision_events(&t.p).len(), 2);

    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.p, "ask-gap6-answer", "allow")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    let after = t.decision_events(&t.p);
    assert_eq!(after.len(), 2, "{after:?}");
    assert!(
        after
            .iter()
            .all(|e| matches!(e.state.as_str(), "handled" | "expired")),
        "answering must close both current and surviving earlier-tenure rows: {after:?}"
    );
}

/// Direct lookup control for `open_child_decision_events_for_card`: verifies the SQL JSON path
/// (`$.payload.interaction_id`) returns every open occurrence of the target card while excluding
/// `keep_occurrence` and leaving another card's open row completely untouched.
#[tokio::test]
async fn open_child_decision_events_for_card_matches_only_the_target_card_and_excludes_kept_and_other_cards(
) {
    let t = tree(
        "row2760-card-lookup-control",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let c2 = {
        let mut app = t.app.lock().await;
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&t.room, "dev-stub")
                    .with_alias("c2")
                    .with_parent_agent_id(&t.p),
            )
            .unwrap();
        crate::test_support::admit_room_test_turn(&mut app, &t.room, agent.id());
        agent.id().to_owned()
    };
    let _target = t.raise(permission("perm-lookup-target", &t.c)).await;
    // Same-agent async control card on `&t.c` (allowed beside `_target` because asking_task_id is set)
    // so a lookup that wrongly matches by agent instead of interaction_id fails this test.
    let _same_agent_control = t.ask_without_waiting(&t.c, "perm-lookup-control");
    // Second control card on sibling child `c2` under `&t.p`.
    let _other_agent_control = t.raise(permission("perm-lookup-control-c2", &c2)).await;
    // Bump target tenure 0 -> 1 -> 2 without withdrawing so target has 3 open rows while control has 1.
    for _ in 0..2 {
        t.runtime
            .owned
            .hand_decision_to(
                &t.room,
                "perm-lookup-target",
                &DecisionHolder::Agent(t.p.clone()),
            )
            .unwrap();
        t.runtime
            .owned
            .record_child_decision_event(&t.room, "perm-lookup-target")
            .unwrap();
    }
    let keep = format!("child-decision-perm-lookup-target-{}-2", t.p);
    let stale = t
        .runtime
        .owned
        .durable_state_store
        .open_child_decision_events_for_card("perm-lookup-target", Some(&keep))
        .unwrap();
    assert_eq!(
        stale.len(),
        2,
        "must find tenure 0 and 1 of target card only: {stale:?}"
    );
    assert!(stale
        .iter()
        .all(|e| e.payload["interaction_id"] == "perm-lookup-target" && e.occurrence_id != keep));

    let all_target = t
        .runtime
        .owned
        .durable_state_store
        .open_child_decision_events_for_card("perm-lookup-target", None)
        .unwrap();
    assert_eq!(
        all_target.len(),
        3,
        "None keep_occurrence must return all 3 open rows of target card only: {all_target:?}"
    );
    assert!(all_target
        .iter()
        .all(|e| e.payload["interaction_id"] == "perm-lookup-target"));

    // Sweeping target card must leave both the same-agent async control and the c2 control untouched.
    t.runtime
        .owned
        .withdraw_stale_child_decision_events("perm-lookup-target", Some(&keep));
    let control_rows = t
        .runtime
        .owned
        .durable_state_store
        .open_child_decision_events_for_card("perm-lookup-control", None)
        .unwrap();
    assert_eq!(
        control_rows.len(),
        1,
        "same-agent async control card must remain untouched: {control_rows:?}"
    );
    let control_c2_rows = t
        .runtime
        .owned
        .durable_state_store
        .open_child_decision_events_for_card("perm-lookup-control-c2", None)
        .unwrap();
    assert_eq!(
        control_c2_rows.len(),
        1,
        "other-agent control card must remain untouched: {control_c2_rows:?}"
    );
}

/// If reading the durable `decision_holders` table fails during the pre-recovery restart window
/// (when `pending_interactions` does not contain the card yet), delivery must defer with an error
/// rather than either delivering an unverified row or expiring a valid pending question.
#[tokio::test]
async fn a_holder_lookup_error_before_recovery_defers_delivery_without_expiring_the_question() {
    let t = tree(
        "row2760-holder-read-err",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let _ended = t.finish_done_turn(&t.p).await;
    assert!(t.session().active_prompt_for_agent(&t.p).is_none());
    let wake = t.ask_without_waiting(&t.c, "ask-holder-read-err");
    let before = t.decision_events(&t.p);
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].state, "pending");

    // Simulate restart window before `driver.recover`, and inject a real `decision_holders` read failure.
    t.runtime
        .owned
        .pending_interactions
        .write()
        .remove(&wake.id);
    rusqlite::Connection::open(t.runtime.owned.durable_state_store.path())
        .unwrap()
        .execute_batch("DROP TABLE decision_holders;")
        .unwrap();

    // `decision_open` remains conservative (never reports closed on read failure).
    assert!(t.runtime.decision_open(&t.room, &before[0]));

    // Delivery defers with Err without delivering or expiring the pending question.
    let delivered = t.runtime.deliver_agent_inbox_for_test(&t.room, &t.p).await;
    assert!(
        delivered.is_err(),
        "delivery must defer when holder lookup fails: {delivered:?}"
    );
    assert_eq!(
        t.decision_events(&t.p)[0].state,
        "pending",
        "holder lookup failure must never expire a valid pending question"
    );
    assert!(
        t.session().active_prompt_for_agent(&t.p).is_none(),
        "delivery must not wake on an unverified row while holder lookup fails"
    );
}
