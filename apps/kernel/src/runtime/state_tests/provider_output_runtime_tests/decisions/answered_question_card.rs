// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Blocked-task Question cards close automatically when answered, while unanswered,
//! unrelated, ambiguous, and non-question cards stay open.
use super::*;
use crate::durable_state::agent_lifecycle::{
    AgentTaskExecution, ExecutionState, InboxEvent, Operation, Outcome, TaskOwnerAction,
};
use crate::runtime::state::agent_task_owner_interactions::question_card_id;
use crate::session::{PromptQueueItem, PromptStatus};

/// Starts a fresh working turn for `agent` and asks a question via `Operation::AskOwner`,
/// raising its Question card in the Room.
async fn ask_question(
    t: &Tree,
    agent: &str,
    prompt_id: &str,
    reason: &str,
    now: u64,
) -> AgentTaskExecution {
    let store = &t.runtime.owned.durable_state_store;
    let run = t
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&t.room, agent)
        .unwrap();
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: t.room.clone(),
            agent: agent.into(),
            prompt: prompt_id.into(),
            run: Some(run.id().into()),
            now,
        })
        .unwrap();
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::AskOwner {
            task: prompt_id.into(),
            prompt: prompt_id.into(),
            reason: reason.into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected blocked task")
    };
    assert_eq!(task.state, ExecutionState::Blocked);
    assert_eq!(task.owner_action, Some(TaskOwnerAction::Question));
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    task
}

/// Sends a message from `sender` to `target` through the real `send_agent_message` path.
async fn send_message_from(t: &Tree, sender: &str, target: &str, text: &str) {
    let session = t.session();
    let sender_agent = t.runtime.owned.agent_store.get_agent(sender).unwrap();
    let run = t
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&t.room, sender)
        .unwrap();
    let sender_prompt_id = session
        .active_prompt_for_agent(sender)
        .map(|p| p.id().to_owned())
        .unwrap_or_else(|| format!("sender-prompt-{sender}"));
    let result = t
        .runtime
        .send_agent_message_for_provider_run(
            &run,
            &session,
            &sender_agent,
            serde_json::json!({
                "agent": target,
                "message": text,
                "origin_prompt_id": sender_prompt_id,
                "urgent": true,
            }),
        )
        .await
        .unwrap();
    assert!(result.ok, "send_agent_message failed: {result:?}");
}

/// Submits a person-authored prompt to `agent` through the real prompt submission path.
async fn send_person_prompt(t: &Tree, agent: &str, prompt_id: &str, text: &str) {
    // Clear any leftover active test prompt so the person's prompt starts cleanly.
    {
        let mut sessions = t.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&t.room).unwrap();
        let _ = session.complete_active_prompt_only(agent);
        sessions.restore_session(session);
    }
    let att_id = t
        .runtime
        .owned
        .attach(crate::attachment::AttachRequest::new(
            &t.room,
            "web-client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap()
        .id()
        .to_string();
    let prompt = PromptQueueItem::new(prompt_id, &att_id, agent, text, PromptStatus::Queued)
        .with_source_attribution("web-client-1", "local");
    assert_eq!(prompt.writer(), Some(crate::session::PromptWriter::Person));
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: t.room.clone(),
        prompt,
        force_queue: true,
        refresh_projection: true,
    };
    let result = t.runtime.submit_prepared_prompt(prepared).await;
    assert!(
        result.is_ok(),
        "person prompt admission failed: {:?}",
        result.err()
    );
}

fn has_card(t: &Tree, card_id: &str) -> bool {
    t.session()
        .active_interactions()
        .iter()
        .any(|card| card.id() == card_id)
}

fn agent_shows_blocked(t: &Tree, agent: &str) -> bool {
    t.runtime
        .owned
        .session_snapshot(&t.room)
        .unwrap()
        .agent_tasks()
        .iter()
        .any(|task| {
            task.agent_id == agent
                && task.state == ExecutionState::Blocked
                && t.runtime.owned.blocked_task_is_open(task).unwrap_or(false)
        })
}

/// 1. Answer by message from the asked agent (parent) closes the Question card,
/// withdraws `child_decision`, and clears "Needs your help".
#[tokio::test]
async fn answer_by_asked_agent_message_closes_question_card() {
    let t = tree(
        "ans-by-parent-msg",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let q = ask_question(&t, &t.c, "q-parent-1", "Which branch should I use?", 1000).await;
    let card = question_card_id(&q);
    assert!(has_card(&t, &card));
    assert!(agent_shows_blocked(&t, &t.c));
    assert_eq!(t.decision_events(&t.p).len(), 1);

    send_message_from(&t, &t.p, &t.c, "Use main.").await;

    assert!(
        !has_card(&t, &card),
        "question card must close when the asked agent answers by message"
    );
    assert!(
        !agent_shows_blocked(&t, &t.c),
        "agent must no longer show Needs your help after the asked agent answers"
    );
    assert!(
        t.all_closed(&t.p),
        "child_decision in parent inbox must close with the card"
    );
    let updated = t
        .runtime
        .owned
        .durable_state_store
        .agent_task(&q.task_id)
        .unwrap()
        .unwrap();
    assert_ne!(updated.state, ExecutionState::Blocked);
}

/// 2. Answer by the person writing to the agent closes the Question card and clears "Needs your help".
#[tokio::test]
async fn answer_by_person_message_closes_question_card() {
    let t = tree(
        "ans-by-person-msg",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let q = ask_question(&t, &t.g, "q-person-1", "Should I deploy now?", 1000).await;
    let card = question_card_id(&q);
    assert!(has_card(&t, &card));
    assert!(agent_shows_blocked(&t, &t.g));

    send_person_prompt(&t, &t.g, "person-reply-1", "Yes, deploy now.").await;

    assert!(
        !has_card(&t, &card),
        "question card must close when the person writes to the agent"
    );
    assert!(
        !agent_shows_blocked(&t, &t.g),
        "agent must no longer show Needs your help after person writes"
    );
}

/// 3. Answer on the card closes the card and leaves the task no longer blocked.
#[tokio::test]
async fn answer_on_card_closes_question_card() {
    let t = tree(
        "ans-on-card",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let q = ask_question(&t, &t.g, "q-card-1", "Pick A or B?", 1000).await;
    let card = question_card_id(&q);
    assert!(has_card(&t, &card));

    t.runtime
        .owned
        .resolve_runtime_interaction(
            &t.room,
            &card,
            "reply",
            Some("Pick A"),
            Some("local"),
            false,
        )
        .unwrap();
    t.runtime
        .retract_stale_task_owner_interactions(&t.room)
        .await;

    assert!(!has_card(&t, &card), "answered card must close");
    assert!(!agent_shows_blocked(&t, &t.g));
}

/// 4. Agent asks, parent answers by message, agent goes on with a new turn and finishes:
/// no card is left and the agent is completed/idle (not Needs your help).
#[tokio::test]
async fn agent_reports_again_after_going_on_leaves_no_card_or_needs_help() {
    let t = tree(
        "report-after-go-on",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let q = ask_question(&t, &t.c, "q-go-1", "Need the release tag.", 1000).await;
    let card = question_card_id(&q);
    assert!(has_card(&t, &card));

    send_message_from(&t, &t.p, &t.c, "Tag is v0.1.4.").await;
    let run = t
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&t.room, &t.c)
        .unwrap();
    let store = &t.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: t.room.clone(),
            agent: t.c.clone(),
            prompt: "turn-after-answer".into(),
            run: Some(run.id().into()),
            now: 2000,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: t.room.clone(),
            agent: t.c.clone(),
            prompt: "turn-after-answer".into(),
            run: run.id().into(),
            has_answer: true,
            cancelled: false,
            now: 2500,
        })
        .unwrap();
    t.runtime
        .retract_stale_task_owner_interactions(&t.room)
        .await;

    assert!(!has_card(&t, &card));
    assert!(!agent_shows_blocked(&t, &t.c));
}

/// 5. Two open questions of one agent:
/// - A plain message from the asked agent closes NEITHER and gives the agent's turn one short
///   line listing the open questions + `agent withdraw`.
/// - The agent withdraws one with `agent withdraw`: the other stays.
/// - Then a plain message from the asked agent closes the remaining single question.
#[tokio::test]
async fn two_open_questions_ambiguous_message_keeps_both_then_withdraw_and_single_answer_closes() {
    let t = tree(
        "two-questions-ambig",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let q1 = ask_question(&t, &t.c, "q-two-1", "Which port for staging?", 1000).await;
    let q2 = ask_question(&t, &t.c, "q-two-2", "Which region for backup?", 2000).await;
    let card1 = question_card_id(&q1);
    let card2 = question_card_id(&q2);
    assert!(has_card(&t, &card1));
    assert!(has_card(&t, &card2));

    // `c` ended its turns after asking; now `c` is idle waiting for answers.
    {
        let mut sessions = t.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&t.room).unwrap();
        let _ = session.complete_active_prompt_only(&t.c);
        sessions.restore_session(session);
    }

    // Plain message while two questions are open: uncertain which one -> neither closes.
    send_message_from(&t, &t.p, &t.c, "Go ahead with the default.").await;
    assert!(
        has_card(&t, &card1) && has_card(&t, &card2),
        "ambiguous message with two open questions must leave both cards open"
    );
    // The delivered turn prompt for `c` must carry the one-line note listing both cards and `agent withdraw`.
    let active_text = t
        .session()
        .active_prompt_for_agent(&t.c)
        .map(|p| p.prompt().to_owned())
        .or_else(|| {
            t.session()
                .queued_prompts_for_agent(&t.c)
                .and_then(|q| q.back().map(|p| p.prompt().to_owned()))
        })
        .or_else(|| {
            t.runtime
                .owned
                .operational_history_store
                .load_session_history_entries(&t.room, Some(&t.c))
                .ok()
                .and_then(|entries| {
                    entries
                        .into_iter()
                        .rev()
                        .find(|e| e.kind == crate::history::SessionHistoryEntryKind::UserPrompt)
                        .map(|e| e.text)
                })
        })
        .unwrap_or_default();
    assert!(
        active_text.contains(&card1)
            && active_text.contains(&card2)
            && active_text.contains("agent withdraw"),
        "ambiguous answer turn must include one short line naming open cards and agent withdraw: {active_text:?}"
    );

    // Agent withdraws q1 -> q1 closes, q2 stays.
    let withdrawn = t
        .runtime
        .owned
        .withdraw_own_blocked_task_card(&t.room, &t.c, &card1)
        .unwrap();
    assert!(withdrawn);
    assert!(!has_card(&t, &card1));
    assert!(has_card(&t, &card2));

    // Now only q2 is open: next plain message from parent closes q2.
    send_message_from(&t, &t.p, &t.c, "Use eu-central for backup.").await;
    assert!(
        !has_card(&t, &card2),
        "once only one question remains, a message from the asked agent closes it"
    );
}

/// 6. Two open questions, answering one explicitly (by card id in a message, or on the card)
/// closes only that one and leaves the other open.
#[tokio::test]
async fn two_questions_named_answer_closes_only_named_one() {
    let t = tree(
        "two-questions-named",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let base = crate::session::unix_epoch_ms() + 10_000;
    let q1 = ask_question(&t, &t.c, "q-named-1", "Approve budget?", base + 1000).await;
    let q2 = ask_question(&t, &t.c, "q-named-2", "Approve timeline?", base + 2000).await;
    let card1 = question_card_id(&q1);
    let card2 = question_card_id(&q2);
    assert!(has_card(&t, &card1) && has_card(&t, &card2));

    send_message_from(&t, &t.p, &t.c, &format!("For {card1}: approved.")).await;
    assert!(!has_card(&t, &card1), "named card must close");
    assert!(has_card(&t, &card2), "other open card must stay open");
}

/// 6b. Two open questions: answering with `Reply to message N` naming the first card's
/// `child_decision` inbox sequence closes only that one and leaves the other open.
#[tokio::test]
async fn two_questions_reply_to_message_sequence_closes_only_that_one() {
    let t = tree(
        "two-questions-reply-seq",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let base = crate::session::unix_epoch_ms() + 10_000;
    let q1 = ask_question(&t, &t.c, "q-seq-1", "First question?", base + 1000).await;
    let q2 = ask_question(&t, &t.c, "q-seq-2", "Second question?", base + 2000).await;
    let card1 = question_card_id(&q1);
    let card2 = question_card_id(&q2);
    assert!(has_card(&t, &card1) && has_card(&t, &card2));

    let decision_seq_1 = t
        .decision_events(&t.p)
        .into_iter()
        .find(|ev| ev.payload["interaction_id"] == card1)
        .expect("parent received child_decision for card1")
        .sequence;

    send_message_from(
        &t,
        &t.p,
        &t.c,
        &format!("Reply to message {decision_seq_1}: yes, proceed."),
    )
    .await;
    assert!(
        !has_card(&t, &card1),
        "card named by Reply to message N must close"
    );
    assert!(has_card(&t, &card2), "the other open card must stay open");
}

/// 7. Same piece of work blocked twice produces one card (newer replaces older).
#[tokio::test]
async fn same_work_blocked_twice_leaves_one_card() {
    let t = tree(
        "same-work-twice",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let q1 = ask_question(&t, &t.c, "q-same-work", "First question?", 1000).await;
    let Outcome::Task(q2) = t
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::AskOwner {
            task: q1.task_id.clone(),
            prompt: q1.prompt_id.clone(),
            reason: "Updated question?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected blocked task")
    };
    t.runtime
        .ensure_task_owner_interaction(q2.clone())
        .await
        .unwrap();
    assert_eq!(q1.task_id, q2.task_id);
    let session = t.session();
    let work_cards: Vec<_> = session
        .active_interactions()
        .iter()
        .filter(|card| card.id().starts_with("work-blocked-q-same-work-"))
        .collect();
    assert_eq!(
        work_cards.len(),
        1,
        "same work blocked twice must keep only one card"
    );
    assert!(work_cards[0].message().contains("Updated question?"));
}

/// 8. An unrelated agent's message closes nothing.
#[tokio::test]
async fn unrelated_agent_message_closes_nothing() {
    let t = tree(
        "unrelated-msg",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let peer = t.agent_at("peer", None, AgentPermissionLevel::Yolo).await;
    let q = ask_question(&t, &t.c, "q-unrel-1", "Waiting on parent.", 1000).await;
    let card = question_card_id(&q);
    assert!(has_card(&t, &card));

    send_message_from(&t, &peer, &t.c, "Unrelated ping from peer.").await;
    assert!(
        has_card(&t, &card),
        "message from an agent that was not asked must not close the card"
    );
    assert!(agent_shows_blocked(&t, &t.c));
}

/// 9. A finish notice (`source_completed`) or timer event closes nothing.
#[tokio::test]
async fn finish_notice_and_timer_close_nothing() {
    let t = tree(
        "finish-and-timer",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let base = crate::session::unix_epoch_ms() + 10_000;
    let q = ask_question(&t, &t.c, "q-evt-1", "Waiting on owner.", base).await;
    let card = question_card_id(&q);
    assert!(has_card(&t, &card));

    let store = &t.runtime.owned.durable_state_store;
    for (kind, occ) in [("source_completed", "done-1"), ("timer_fired", "timer-1")] {
        let mut ev = crate::durable_state::agent_lifecycle::occurrence(
            &t.room,
            &t.c,
            &t.p,
            occ,
            kind,
            serde_json::json!({"ok": true}),
        );
        ev.arrived_at_ms = Some(base + 1000);
        store.agent_lifecycle(Operation::Occur(ev)).unwrap();
    }
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();

    assert!(
        has_card(&t, &card),
        "finish notice and timer events must not close an unanswered question card"
    );
    assert!(agent_shows_blocked(&t, &t.c));
}

/// 10. Restart between question and answer keeps the card open; answering after restart closes it;
/// restart after answer keeps it closed.
#[tokio::test]
async fn restart_between_question_and_answer_and_after_answer() {
    let t = tree(
        "restart-roundtrip",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let base = crate::session::unix_epoch_ms() + 10_000;
    let q = ask_question(&t, &t.c, "q-restart-1", "Confirm restart test?", base).await;
    let card = question_card_id(&q);
    assert!(has_card(&t, &card));

    // Simulate restart before answer: card must survive.
    t.lose_reply_channels();
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    assert!(
        has_card(&t, &card),
        "unanswered question card must stay open across restart"
    );

    // Parent answers after restart: card must close.
    send_message_from(&t, &t.p, &t.c, "Confirmed after restart.").await;
    assert!(
        !has_card(&t, &card),
        "answer after restart must close the card"
    );
    assert!(!agent_shows_blocked(&t, &t.c));

    // Simulate restart after answer: card must stay closed.
    t.lose_reply_channels();
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    assert!(
        !has_card(&t, &card),
        "answered question card must remain closed after restart"
    );
}

/// 11. Left-over cards from before the upgrade are settled at first start by the same chronological
/// rule: sequential answered questions close, unanswered stays, nothing deleted from history.
#[tokio::test]
async fn leftover_cards_settled_at_first_start_by_same_rule() {
    let t = tree(
        "leftover-startup",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let peer = t.agent_at("peer", None, AgentPermissionLevel::Yolo).await;
    let store = &t.runtime.owned.durable_state_store;

    // Seed durable state as if left behind by an older kernel version, in real chronological order:
    // Q1 blocked -> parent sends M1 (answers Q1)
    // -> Q2 blocked -> parent sends M2 (answers Q2)
    // -> Q3 blocked -> unrelated peer sends M3 (does NOT answer Q3)
    let tick = || tokio::time::sleep(std::time::Duration::from_millis(5));
    tick().await;
    let q1 = ask_question(
        &t,
        &t.c,
        "q-old-1",
        "Old question 1?",
        crate::session::unix_epoch_ms(),
    )
    .await;
    tick().await;
    store
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::occurrence(
                &t.room,
                &t.c,
                &t.p,
                "old-m1",
                "message",
                serde_json::json!({"message": "Answer 1", "sender_agent_id": &t.p}),
            ),
        ))
        .unwrap();
    tick().await;
    let q2 = ask_question(
        &t,
        &t.c,
        "q-old-2",
        "Old question 2?",
        crate::session::unix_epoch_ms(),
    )
    .await;
    tick().await;
    store
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::occurrence(
                &t.room,
                &t.c,
                &t.p,
                "old-m2",
                "message",
                serde_json::json!({"message": "Answer 2", "sender_agent_id": &t.p}),
            ),
        ))
        .unwrap();
    tick().await;
    let q3 = ask_question(
        &t,
        &t.c,
        "q-old-3",
        "Old question 3?",
        crate::session::unix_epoch_ms(),
    )
    .await;
    tick().await;
    store
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::occurrence(
                &t.room,
                &t.c,
                &peer,
                "old-m3",
                "message",
                serde_json::json!({"message": "Unrelated peer", "sender_agent_id": &peer}),
            ),
        ))
        .unwrap();
    let card1 = question_card_id(&q1);
    let card2 = question_card_id(&q2);
    let card3 = question_card_id(&q3);

    // Record history before first-start sweep to verify nothing is deleted.
    let history_before = t
        .runtime
        .owned
        .operational_history_store
        .load_session_history_entries(&t.room, None)
        .unwrap()
        .len();

    // Simulate first start with the new version (lost in-memory channels + sweep).
    t.lose_reply_channels();
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();

    assert!(
        !has_card(&t, &card1),
        "left-over answered Q1 must close at first start"
    );
    assert!(
        !has_card(&t, &card2),
        "left-over answered Q2 must close at first start"
    );
    assert!(
        has_card(&t, &card3),
        "left-over unanswered Q3 must stay open at first start"
    );

    let history_after = t
        .runtime
        .owned
        .operational_history_store
        .load_session_history_entries(&t.room, None)
        .unwrap()
        .len();
    assert!(
        history_after >= history_before,
        "settling left-over cards must never delete history"
    );
}

/// 12. Secret / Vault / payment cards are never touched by messages.
#[tokio::test]
async fn secret_card_is_not_touched_by_person_message() {
    let t = tree(
        "secret-untouched",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let secret = RuntimeInteraction::new(
        "secret-card-1",
        &t.g,
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Warning,
        Some("Secret".into()),
        "Enter API key",
        vec![],
        Some(RuntimeInteractionCustomChoice::secret(
            "secret", "API key", None, None, None,
        )),
        None,
        None,
    );
    let _rx = t.raise(secret).await;
    assert!(has_card(&t, "secret-card-1"));

    send_person_prompt(&t, &t.g, "person-msg-secret", "Here is a message.").await;
    assert!(
        has_card(&t, "secret-card-1"),
        "secret cards must never be closed by ordinary messages"
    );
}

/// 13. An ambiguous message evaluated while two questions are open must never retroactively
/// settle the remaining question on a later sweep or restart after the other question closes.
#[tokio::test]
async fn ambiguous_message_is_not_replayed_onto_remaining_question_after_other_closes() {
    let t = tree(
        "ambiguous-no-replay",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let now = crate::session::unix_epoch_ms();
    let q1 = ask_question(&t, &t.c, "q-amb-1", "First open question?", now).await;
    let q2 = ask_question(&t, &t.c, "q-amb-2", "Second open question?", now + 1).await;
    let card1 = question_card_id(&q1);
    let card2 = question_card_id(&q2);
    assert!(has_card(&t, &card1) && has_card(&t, &card2));

    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    send_message_from(&t, &t.p, &t.c, "Go ahead with the default.").await;
    assert!(has_card(&t, &card1) && has_card(&t, &card2));

    let withdrawn = t
        .runtime
        .owned
        .withdraw_own_blocked_task_card(&t.room, &t.c, &card1)
        .unwrap();
    assert!(withdrawn);
    assert!(!has_card(&t, &card1));
    assert!(has_card(&t, &card2));

    // Simulate restart + startup replay: must not apply the earlier ambiguous message to Q2.
    t.runtime
        .settle_leftover_answered_questions()
        .await
        .unwrap();
    let q2_after_replay = t
        .runtime
        .owned
        .durable_state_store
        .agent_task(&q2.task_id)
        .unwrap()
        .unwrap();
    let consumed = t
        .runtime
        .owned
        .durable_state_store
        .consumed_question_answer_keys(&t.room, &t.c)
        .unwrap();
    assert!(
        has_card(&t, &card2),
        "earlier ambiguous message must not settle remaining unanswered Q2 on replay (q2={q2_after_replay:?}, consumed={consumed:?})"
    );
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    let q2_after_sweep = t
        .runtime
        .owned
        .durable_state_store
        .agent_task(&q2.task_id)
        .unwrap()
        .unwrap();
    assert!(
        has_card(&t, &card2),
        "earlier ambiguous message must not settle remaining unanswered Q2 on sweep (q2={q2_after_sweep:?}, consumed={consumed:?})"
    );
}

/// 14. A person prompt recorded in history with a `steering-prompt:` or `resumed-prompt:` merge key
/// must match the live `prompt:<id>` key so replay never reuses it to settle a second open card.
#[tokio::test]
async fn steered_or_resumed_person_prompt_does_not_settle_second_question_on_replay() {
    let t = tree(
        "steered-no-replay",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let now = crate::session::unix_epoch_ms();
    let q1 = ask_question(&t, &t.g, "q-steer-1", "First question?", now).await;
    let q2 = ask_question(&t, &t.g, "q-steer-2", "Second question?", now + 1).await;
    let card1 = question_card_id(&q1);
    let card2 = question_card_id(&q2);
    assert!(has_card(&t, &card1) && has_card(&t, &card2));

    // Live steered prompt names Q1 -> settles Q1, leaves Q2 open.
    send_person_prompt(
        &t,
        &t.g,
        "person-steer-1",
        &format!("For {card1}, yes proceed."),
    )
    .await;
    assert!(!has_card(&t, &card1));
    assert!(has_card(&t, &card2));

    // Simulate operational history storing steering/resumed merge keys for the same prompt ID.
    let later = crate::session::unix_epoch_ms() + 10;
    for prefix in [
        crate::history::STEERING_PROMPT_MERGE_KEY_PREFIX,
        crate::history::RESUMED_PROMPT_MERGE_KEY_PREFIX,
    ] {
        let mut entry = crate::history::SessionHistoryEntry::user_prompt_with_attachments(
            &t.room,
            "person-web-att",
            &t.g,
            "Yes, proceed.",
            &[],
        );
        entry.timestamp_ms = later;
        entry.prompt_origin = Some(crate::session::PromptOrigin::Chariox);
        entry.merge_key = Some(format!("{prefix}person-steer-1"));
        t.runtime
            .owned
            .operational_history_store
            .append_transcript(&entry, crate::history::HistoryEventTurnContext::default())
            .unwrap();
    }

    t.runtime
        .settle_leftover_answered_questions()
        .await
        .unwrap();
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    assert!(
        has_card(&t, &card2),
        "steered/resumed person prompt already consumed live must not settle Q2 on sweep"
    );
}

/// 15. Non-person prompts (SMS/Messages, guest, internal echo IDs, kernel-scheduled) must never
/// settle open Question cards on live arrival or on replay.
#[tokio::test]
async fn non_person_prompts_never_settle_question_cards_live_or_on_replay() {
    let t = tree(
        "non-person-no-settle",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let q = ask_question(
        &t,
        &t.g,
        "q-non-person",
        "Should I continue?",
        crate::session::unix_epoch_ms(),
    )
    .await;
    let card = question_card_id(&q);
    assert!(has_card(&t, &card));

    // Live non-person prompts (SMS author, guest, internal echo ID) must not close the card.
    let att_id = t
        .runtime
        .owned
        .attach(crate::attachment::AttachRequest::new(
            &t.room,
            "web-client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap()
        .id()
        .to_string();
    let sms_prompt = PromptQueueItem::new(
        "sms-prompt-1",
        &att_id,
        &t.g,
        "Incoming text",
        PromptStatus::Queued,
    )
    .with_source_attribution("web-client-1", "local")
    .with_prompt_author("Messages");
    assert_ne!(
        sms_prompt.writer(),
        Some(crate::session::PromptWriter::Person)
    );
    let sms_res = t
        .runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: t.room.clone(),
            prompt: sms_prompt,
            force_queue: true,
            refresh_projection: true,
        })
        .await;
    assert!(
        sms_res.is_ok(),
        "SMS prompt admission failed: {:?}",
        sms_res.err()
    );
    assert!(
        has_card(&t, &card),
        "SMS prompt must not close question card"
    );

    let internal_prompt = PromptQueueItem::new(
        "usage-resume-1",
        &att_id,
        &t.g,
        "Resume after usage limit",
        PromptStatus::Queued,
    )
    .with_source_attribution("web-client-1", "local");
    assert_ne!(
        internal_prompt.writer(),
        Some(crate::session::PromptWriter::Person)
    );
    let internal_res = t
        .runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: t.room.clone(),
            prompt: internal_prompt,
            force_queue: true,
            refresh_projection: true,
        })
        .await;
    assert!(
        internal_res.is_ok(),
        "internal prompt admission failed: {:?}",
        internal_res.err()
    );
    assert!(
        has_card(&t, &card),
        "internal echo prompt must not close question card"
    );

    // Live phone-call / scheduled prompt attributed via `agent-schedules:<room>` attachment
    // without pre-populated `source_attribution` must not close the card.
    let trigger_att_id = t
        .runtime
        .owned
        .ensure_agent_trigger_attachment(&t.room)
        .unwrap();
    let phone_call_prompt = PromptQueueItem::new(
        "phone-call-1",
        &trigger_att_id,
        &t.g,
        "Spoken call turn",
        PromptStatus::Queued,
    );
    let phone_res = t
        .runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: t.room.clone(),
            prompt: phone_call_prompt,
            force_queue: true,
            refresh_projection: true,
        })
        .await;
    assert!(
        phone_res.is_ok(),
        "phone-call prompt admission failed: {:?}",
        phone_res.err()
    );
    assert!(
        has_card(&t, &card),
        "agent-schedules / phone-call prompt must not close question card"
    );

    // Live metaagent pending-draft prompt attributed via `metaagent:*` attachment without
    // pre-populated `source_attribution` must not close the card.
    let meta_att_id = t
        .runtime
        .owned
        .attach(crate::attachment::AttachRequest::new(
            &t.room,
            format!("metaagent:{}:task", t.g),
            crate::attachment::ClientCapabilityLevel::AutomationOnly,
        ))
        .unwrap()
        .id()
        .to_string();
    let draft_prompt = PromptQueueItem::new(
        "pending-draft:task-1",
        &meta_att_id,
        &t.g,
        "Queued metaagent task",
        PromptStatus::Queued,
    );
    let draft_res = t
        .runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: t.room.clone(),
            prompt: draft_prompt,
            force_queue: true,
            refresh_projection: true,
        })
        .await;
    assert!(
        draft_res.is_ok(),
        "metaagent draft prompt admission failed: {:?}",
        draft_res.err()
    );
    assert!(
        has_card(&t, &card),
        "metaagent pending-draft prompt must not close question card"
    );

    // Replay with non-person history entries (prompt_author set, internal echo merge_key,
    // phone-call / pending-draft merge_keys, and agent-schedules attachment) must also leave the
    // card open.
    let later = crate::session::unix_epoch_ms() + 10;
    let mut authored_entry = crate::history::SessionHistoryEntry::user_prompt_with_attachments(
        &t.room,
        "person-web-att",
        &t.g,
        "Incoming SMS",
        &[],
    );
    authored_entry.timestamp_ms = later;
    authored_entry.prompt_origin = Some(crate::session::PromptOrigin::Chariox);
    authored_entry.prompt_author = Some("Messages".into());
    authored_entry.merge_key = Some("prompt:sms-history-1".into());
    t.runtime
        .owned
        .operational_history_store
        .append_transcript(
            &authored_entry,
            crate::history::HistoryEventTurnContext::default(),
        )
        .unwrap();

    for (offset, (att, merge_key, text)) in [
        (
            "person-web-att",
            "prompt:usage-resume-history-1",
            "Resume after usage limit",
        ),
        (
            trigger_att_id.as_str(),
            "prompt:scheduled-history-1",
            "Scheduled trigger prompt",
        ),
        (
            "detached-att-after-restart",
            "prompt:phone-call-history-1",
            "Phone call after restart",
        ),
        (
            "detached-att-after-restart",
            "prompt:pending-draft:history-1",
            "Pending draft after restart",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut entry = crate::history::SessionHistoryEntry::user_prompt_with_attachments(
            &t.room,
            att,
            &t.g,
            text,
            &[],
        );
        entry.timestamp_ms = later + 1 + offset as u64;
        entry.prompt_origin = Some(crate::session::PromptOrigin::Chariox);
        entry.merge_key = Some(merge_key.into());
        t.runtime
            .owned
            .operational_history_store
            .append_transcript(&entry, crate::history::HistoryEventTurnContext::default())
            .unwrap();
    }

    t.runtime
        .settle_leftover_answered_questions()
        .await
        .unwrap();
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    assert!(
        has_card(&t, &card),
        "non-person history entries must not settle question card on sweep"
    );
}

/// 16. A person prompt that fails validation/admission (e.g. allow_queue=false while busy) must
/// not close an open Question card.
#[tokio::test]
async fn rejected_person_prompt_leaves_question_card_open() {
    let t = tree(
        "rejected-prompt-keeps-card",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let q = ask_question(
        &t,
        &t.g,
        "q-rejected",
        "Proceed with deploy?",
        crate::session::unix_epoch_ms(),
    )
    .await;
    let card = question_card_id(&q);
    assert!(has_card(&t, &card));

    // Put an active prompt on `t.g` and submit with allow_queue=false so admission fails AFTER
    // pre-flight checks inside `submit_local_prepared_prompt_with_queue_policy`.
    let att_id = t
        .runtime
        .owned
        .attach(crate::attachment::AttachRequest::new(
            &t.room,
            "web-client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap()
        .id()
        .to_string();
    {
        let mut sessions = t.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&t.room).unwrap();
        let active = PromptQueueItem::new(
            "busy-prompt-1",
            &att_id,
            &t.g,
            "Already running",
            PromptStatus::Running,
        );
        let _ = session.complete_active_prompt_only(&t.g);
        let _ = session.submit_prompt(active);
        sessions.restore_session(session);
    }
    let prompt = PromptQueueItem::new(
        "person-rejected-1",
        &att_id,
        &t.g,
        "Yes, proceed.",
        PromptStatus::Queued,
    )
    .with_source_attribution("web-client-1", "local");
    let rejected = t
        .runtime
        .submit_prepared_prompt_with_queue_policy(
            crate::app::KernelPreparedPromptSubmission {
                session_id: t.room.clone(),
                prompt,
                force_queue: false,
                refresh_projection: true,
            },
            false,
        )
        .await;
    assert!(
        rejected.is_err(),
        "prompt rejected by allow_queue=false must return Err"
    );
    assert!(
        has_card(&t, &card),
        "rejected person prompt must leave question card open"
    );
}

/// 17. Question cards escalated from a parent agent to `DecisionHolder::User` must not be closed
/// by a later parent message either live or on startup replay after a restart.
#[tokio::test]
async fn escalated_user_card_is_not_closed_by_parent_message_after_restart() {
    let t = tree(
        "escalated-user-no-replay",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let now = crate::session::unix_epoch_ms();
    let q1 = ask_question(&t, &t.c, "q-esc-1", "First escalated question?", now).await;
    let q2 = ask_question(&t, &t.c, "q-esc-2", "Second escalated question?", now + 1).await;
    let card1 = question_card_id(&q1);
    let card2 = question_card_id(&q2);
    assert!(has_card(&t, &card1) && has_card(&t, &card2));

    // Escalate both cards from parent (`t.p`) to `DecisionHolder::User` via the real hand-on path.
    t.runtime
        .owned
        .hand_decision_to(&t.room, &card1, &DecisionHolder::User)
        .unwrap();
    t.runtime
        .owned
        .hand_decision_to(&t.room, &card2, &DecisionHolder::User)
        .unwrap();
    assert_eq!(t.holder(&card1), DecisionHolder::User);
    assert_eq!(t.holder(&card2), DecisionHolder::User);

    // Parent sends a message after escalation: live check ignores it because User holds both cards.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    send_message_from(&t, &t.p, &t.c, "Unrelated note from parent.").await;
    assert!(has_card(&t, &card1) && has_card(&t, &card2));

    // Close Q1; Q2 remains open and held by User.
    let withdrawn = t
        .runtime
        .owned
        .withdraw_own_blocked_task_card(&t.room, &t.c, &card1)
        .unwrap();
    assert!(withdrawn);
    assert!(!has_card(&t, &card1));
    assert!(has_card(&t, &card2));

    // Simulate kernel restart: in-memory pending_interactions is empty before startup replay runs.
    t.runtime.owned.pending_interactions.write().clear();
    t.runtime
        .settle_leftover_answered_questions()
        .await
        .unwrap();
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();

    let q2_after = t
        .runtime
        .owned
        .durable_state_store
        .agent_task(&q2.task_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        q2_after.state,
        ExecutionState::Blocked,
        "startup replay must not settle a User-escalated card with a parent message"
    );
    assert!(
        has_card(&t, &card2),
        "User-escalated Q2 card must remain open after restart replay"
    );
}
