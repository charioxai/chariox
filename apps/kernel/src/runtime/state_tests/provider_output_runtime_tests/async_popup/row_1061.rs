//! Row 1061: obsolete cards close everywhere, raising agents can withdraw their own cards,
//! choice-less cards can be dismissed, and expired cards stop waking their agent.
use super::*;
use crate::durable_state::agent_lifecycle::Operation;
use crate::local::{InboxCardChange, LocalDaemonResponse, SetInboxCardStateRequest};
use crate::runtime::state::WithdrawCardStatus;

fn agent_token(f: &Fixture) -> String {
    f.runtime
        .owned
        .provider_store
        .get_run(&f.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned()
}

fn local_caller() -> crate::runtime::command::KernelCaller {
    let mut caller = crate::runtime::command::KernelCaller::for_source(
        &crate::runtime::command::KernelCommandSource::LocalCli,
    )
    .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    caller.caller_id = "owner-client".into();
    caller.client_id = Some("owner-client".into());
    caller.user_id = Some("local".into());
    caller
}

async fn inbox_card_ids(f: &Fixture) -> Vec<String> {
    let response =
        crate::runtime::person_inbox::execute_person_inbox_request(&f.runtime, &local_caller())
            .expect("GetPersonInbox must succeed");
    let LocalDaemonResponse::PersonInbox { cards, .. } = response else {
        panic!("expected PersonInbox response, got {response:?}");
    };
    cards.into_iter().map(|card| card.card_id).collect()
}

#[tokio::test]
async fn row_1061_raising_agent_withdraws_async_card_and_closes_everywhere() {
    let f = fixture("row-1061-withdraw-async", true).await;
    f.begin(&f.prompt_id);
    let raised = ask(&f, serde_json::json!({})).await;
    let id = raised["interaction_id"].as_str().unwrap().to_owned();

    assert!(
        inbox_card_ids(&f).await.contains(&id),
        "raised card must appear in Notification Center"
    );
    let seq_before = f.runtime.person_inbox_change_sequence();

    // Another agent in the same Room cannot withdraw someone else's card.
    assert_eq!(
        f.runtime
            .withdraw_agent_card(&f.room, "foreign-agent", &id)
            .await
            .unwrap(),
        WithdrawCardStatus::NotRaiser
    );
    assert!(
        inbox_card_ids(&f).await.contains(&id),
        "refused foreign withdrawal must leave the card open"
    );

    // Raising agent withdraws its card via chariox.events.cancel_wake.
    let token = agent_token(&f);
    let cancel_result = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.events.cancel_wake",
            serde_json::json!({
                "work_id": f.prompt_id,
                "origin_prompt_id": f.prompt_id,
                "wake_id": id,
            }),
        )
        .await
        .unwrap();
    assert!(cancel_result.ok, "{cancel_result:?}");
    assert_eq!(cancel_result.payload["settled"], true);
    assert_eq!(cancel_result.payload["final_state"], "cancelled");

    assert!(
        f.runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .iter()
            .all(|card| card.id() != id),
        "withdrawn card must leave the Room"
    );
    assert!(
        !inbox_card_ids(&f).await.contains(&id),
        "withdrawn card must leave Notification Center"
    );
    assert!(
        f.runtime.person_inbox_change_sequence() > seq_before,
        "withdrawing a card must signal PersonInboxChanged"
    );

    // Raising a second card and withdrawing it via `agent withdraw` closes it everywhere too.
    let second = ask(&f, serde_json::json!({})).await;
    let second_id = second["interaction_id"].as_str().unwrap().to_owned();
    let seq_before_second = f.runtime.person_inbox_change_sequence();
    assert_eq!(
        f.runtime
            .withdraw_agent_card(&f.room, &f.agent, &second_id)
            .await
            .unwrap(),
        WithdrawCardStatus::Withdrawn
    );
    assert!(!inbox_card_ids(&f).await.contains(&second_id));
    assert!(f.runtime.person_inbox_change_sequence() > seq_before_second);
    // Calling withdraw again on an already-closed card reports already_closed cleanly.
    assert_eq!(
        f.runtime
            .withdraw_agent_card(&f.room, &f.agent, &second_id)
            .await
            .unwrap(),
        WithdrawCardStatus::AlreadyClosed
    );
}

#[tokio::test]
async fn row_1061_choiceless_card_can_be_dismissed_via_respond_and_inbox_dismiss() {
    let f = fixture("row-1061-choiceless-dismiss", true).await;
    f.begin(&f.prompt_id);

    // Part A: request_popup with choices:[] now carries built-in Cancel and closes with cancelled.
    let raised = ask(&f, serde_json::json!({"choices": []})).await;
    let id = raised["interaction_id"].as_str().unwrap().to_owned();
    let card = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .find(|c| c.id() == id)
        .unwrap()
        .clone();
    assert_eq!(card.choices().len(), 1);
    assert_eq!(card.choices()[0].id(), "cancel");
    let seq_before = f.runtime.person_inbox_change_sequence();
    f.runtime
        .resolve_runtime_interaction(&f.room, &id, "cancel", None)
        .await
        .unwrap();
    assert_eq!(answers(&f, &id)[0]["status"], "cancelled");
    assert!(!inbox_card_ids(&f).await.contains(&id));
    assert!(
        f.runtime.person_inbox_change_sequence() > seq_before,
        "answering a Room card must notify Notification Center"
    );

    // Part B: a pre-existing / zero-choice card (choices: []) can be dismissed via RespondToInteraction("cancel")
    // AND via SetInboxCardState(Dismiss).
    for (suffix, via_inbox_dismiss) in [("respond", false), ("inbox", true)] {
        let legacy_id = format!("legacy-choiceless-{suffix}");
        let interaction = crate::session::RuntimeInteraction::new(
            legacy_id.clone(),
            f.agent.clone(),
            crate::session::RuntimeInteractionKind::Choice,
            crate::session::RuntimeInteractionLevel::Info,
            Some("Legacy free-text card".into()),
            "No fixed choices on this card",
            Vec::new(),
            Some(crate::session::RuntimeInteractionCustomChoice::new(
                "reply",
                "",
                None,
                Some(1),
                None,
            )),
            None,
            None,
        )
        .with_card_type("Question");
        let (tx, rx) = tokio::sync::oneshot::channel();
        f.runtime
            .owned
            .register_runtime_interaction(
                crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                    crate::runtime::state::InteractionSurface::named("Question"),
                    interaction,
                ),
                &f.room,
                tx,
                None,
                None,
                None,
            )
            .unwrap();
        assert!(inbox_card_ids(&f).await.contains(&legacy_id));
        let seq_before = f.runtime.person_inbox_change_sequence();

        if via_inbox_dismiss {
            crate::runtime::person_inbox::execute_set_inbox_card_state(
                &f.runtime,
                SetInboxCardStateRequest {
                    card_ids: vec![legacy_id.clone()],
                    change: InboxCardChange::Dismiss {},
                },
                &local_caller(),
            )
            .expect("SetInboxCardState Dismiss must close a zero-choice NeedsYou card");
        } else {
            f.runtime
                .resolve_runtime_interaction(&f.room, &legacy_id, "cancel", None)
                .await
                .expect("RespondToInteraction cancel must close a zero-choice card");
        }

        let resolution = rx.await.expect("responder must receive cancel resolution");
        assert_eq!(resolution.status, "answered");
        assert_eq!(resolution.choice_id.as_deref(), Some("cancel"));
        assert!(!inbox_card_ids(&f).await.contains(&legacy_id));
        assert!(f.runtime.person_inbox_change_sequence() > seq_before);
    }
}

#[tokio::test]
async fn row_1061_expired_card_settles_and_stops_waking_agent() {
    let f = fixture("row-1061-expired-no-rewake", true).await;
    f.begin(&f.prompt_id);
    let raised = ask(&f, serde_json::json!({"timeout_sec": 1})).await;
    let id = raised["interaction_id"].as_str().unwrap().to_owned();

    // Simulate missing in-memory pending entry (e.g. orphaned card whose wake remained running past deadline).
    f.runtime.owned.pending_interactions.write().remove(&id);
    let wake = f.store().agent_wake(&id).unwrap().unwrap();
    let past_deadline = wake.next_due_ms.unwrap().saturating_add(5_000);
    let seq_before = f.runtime.person_inbox_change_sequence();

    f.runtime.tick_interaction_wakes(past_deadline).unwrap();

    let settled_wake = f.store().agent_wake(&id).unwrap().unwrap();
    assert!(
        matches!(settled_wake.state.as_str(), "exited" | "lost"),
        "expired card wake must settle terminal, got {settled_wake:?}"
    );
    assert_eq!(
        settled_wake.next_due_ms, None,
        "expired card wake must clear next_due_ms"
    );
    assert!(
        !inbox_card_ids(&f).await.contains(&id),
        "expired card must leave Notification Center"
    );
    assert!(f.runtime.person_inbox_change_sequence() > seq_before);

    let events_after_first_tick = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap().len();

    // Subsequent scheduler ticks MUST NOT emit any additional inbox events or wakes.
    for offset in [1_000_u64, 2_000, 5_000] {
        f.runtime
            .tick_interaction_wakes(past_deadline + offset)
            .unwrap();
    }
    let events_after_more_ticks = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap().len();
    assert_eq!(
        events_after_more_ticks, events_after_first_tick,
        "expired card must never emit repeated wakes on later scheduler ticks"
    );

    // Part B: recover_driver_wakes on an already-expired interaction wake must return Lost without re-arming.
    let second = ask(&f, serde_json::json!({"timeout_sec": 1})).await;
    let second_id = second["interaction_id"].as_str().unwrap().to_owned();
    let mut expired_wake = f.store().agent_wake(&second_id).unwrap().unwrap();
    expired_wake.next_due_ms = Some(crate::session::unix_epoch_ms().saturating_sub(10_000));
    let recovery = f
        .runtime
        .owned
        .agent_wakes
        .drivers
        .get("interaction")
        .unwrap()
        .recover(&expired_wake);
    assert!(
        matches!(
            recovery,
            crate::runtime::state::wake_driver::Recovery::Lost(_)
        ),
        "recover must not re-arm an already-expired card, got {recovery:?}"
    );
    assert!(
        !inbox_card_ids(&f).await.contains(&second_id),
        "expired card removed during recovery must leave Notification Center"
    );
}

#[tokio::test]
async fn row_1061_blocked_task_card_and_stale_child_decision_retire_cleanly() {
    let f = fixture("row-1061-blocked-and-stale-decision", true).await;
    f.begin(&f.prompt_id);

    // 1. Blocked-task question card (`work-blocked-...`): raising agent withdraws via withdraw_agent_card.
    let token = agent_token(&f);
    let blocked = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.events.blocked",
            serde_json::json!({
                "work_id": f.prompt_id,
                "origin_prompt_id": f.prompt_id,
                "reason": "Need owner confirmation on route",
            }),
        )
        .await
        .unwrap();
    assert!(blocked.ok, "{blocked:?}");
    let task = f.store().agent_task(&f.prompt_id).unwrap().unwrap();
    f.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let blocked_card_id = format!("work-blocked-{}-{}", task.task_id, task.blocked_revision);
    assert!(inbox_card_ids(&f).await.contains(&blocked_card_id));
    assert_eq!(
        f.runtime
            .withdraw_agent_card(&f.room, "foreign-agent", &blocked_card_id)
            .await
            .unwrap(),
        WithdrawCardStatus::NotRaiser
    );

    let seq_before = f.runtime.person_inbox_change_sequence();
    assert_eq!(
        f.runtime
            .withdraw_agent_card(&f.room, &f.agent, &blocked_card_id)
            .await
            .unwrap(),
        WithdrawCardStatus::Withdrawn
    );
    assert!(!inbox_card_ids(&f).await.contains(&blocked_card_id));
    assert!(f.runtime.person_inbox_change_sequence() > seq_before);
    assert!(f
        .store()
        .task_card_is_dismissed(&task.task_id, task.blocked_revision)
        .unwrap());
    // Re-running ensure_task_owner_interaction must NOT re-open the withdrawn card.
    f.runtime.ensure_task_owner_interaction(task).await.unwrap();
    assert!(!inbox_card_ids(&f).await.contains(&blocked_card_id));

    // 2. Stale child_decision inbox event for a closed/expired card is expired by deliver_agent_inbox.
    let stale_card_id = "stale-expired-card";
    let mut stale_event = crate::durable_state::agent_lifecycle::occurrence(
        &f.room,
        &f.agent,
        "sub-agent",
        &format!("decision-{stale_card_id}"),
        crate::runtime::state::decision_holder::CHILD_DECISION_EVENT,
        serde_json::json!({
            "interaction_id": stale_card_id,
            "needs_answer": true,
        }),
    );
    stale_event.urgent = true;
    f.store()
        .agent_lifecycle(Operation::Occur(stale_event))
        .unwrap();
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    let stale_events: Vec<_> = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.payload["interaction_id"] == stale_card_id)
        .collect();
    assert_eq!(stale_events.len(), 1);
    assert_eq!(
        stale_events[0].state, "expired",
        "stale child_decision for a closed/expired card must be expired without waking its agent"
    );
}

#[tokio::test]
async fn row_1061_withdrawing_blocking_popup_does_not_apply_timeout_default() {
    let f = fixture("row-1061-withdraw-blocking-no-default", true).await;
    f.begin(&f.prompt_id);

    let interaction_id = "interaction-blocking-withdraw-1061";
    let interaction = crate::session::RuntimeInteraction::new(
        interaction_id.to_string(),
        f.agent.clone(),
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Info,
        Some("Confirm action".to_string()),
        "Proceed with deployment?".to_string(),
        vec![
            crate::session::RuntimeInteractionChoice::new(
                "proceed".to_string(),
                "Proceed".to_string(),
                "Proceed now.".to_string(),
                None,
            ),
            crate::session::RuntimeInteractionChoice::new(
                "cancel".to_string(),
                "Cancel".to_string(),
                "Do not proceed.".to_string(),
                None,
            ),
        ],
        Some(crate::session::RuntimeInteractionCustomChoice::new(
            "reply",
            "",
            None,
            Some(1),
            None,
        )),
        Some(60),
        Some("proceed".to_string()),
    )
    .with_card_type("Question");
    let (tx, rx) = tokio::sync::oneshot::channel();
    f.runtime
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("Question"),
                interaction,
            ),
            &f.room,
            tx,
            None,
            None,
            None,
        )
        .expect("blocking popup should register");

    assert!(inbox_card_ids(&f)
        .await
        .contains(&interaction_id.to_string()));
    let seq_before = f.runtime.person_inbox_change_sequence();

    let status = f
        .runtime
        .withdraw_agent_card(&f.room, &f.agent, interaction_id)
        .await
        .expect("raising agent may withdraw its open blocking popup");
    assert_eq!(
        status,
        crate::runtime::state::tool_dispatch::agent_wakes::WithdrawCardStatus::Withdrawn
    );

    let resolution = rx
        .await
        .expect("blocking popup waiter should receive withdrawal settlement");
    assert_eq!(
        resolution.status, "cancelled",
        "withdrawing a blocking popup must report cancelled, not timed_out"
    );
    assert_eq!(
        resolution.choice_id, None,
        "withdrawing a blocking popup must not apply default_on_timeout"
    );
    assert_eq!(
        resolution.reply, None,
        "withdrawing a blocking popup must not synthesize the timeout default reply"
    );
    assert!(resolution.withdrawn);
    assert!(!inbox_card_ids(&f)
        .await
        .contains(&interaction_id.to_string()));
    assert!(f.runtime.person_inbox_change_sequence() > seq_before);
}
