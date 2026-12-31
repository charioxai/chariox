// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 3113: a decision an agent holds is that agent's to do, not the person's. Their Inbox (banner,
//! bell, Needs you, locked screen) takes it when it reaches them; the card stays in the top panel.
use super::*;
use crate::local::{LocalDaemonResponse, LockNotificationKind};
use crate::runtime::person_inbox::{execute_person_inbox_request, lock_notification_summaries};
use crate::runtime::state::decision_holder::DecisionHolder;

fn question(id: &str, agent: &str, level: RuntimeInteractionLevel) -> RuntimeInteraction {
    RuntimeInteraction::new(
        id,
        agent,
        RuntimeInteractionKind::Choice,
        level,
        Some("Question".into()),
        "Pick green or yellow?",
        vec![
            RuntimeInteractionChoice::new("green", "Green", "green", None),
            RuntimeInteractionChoice::new("yellow", "Yellow", "yellow", None),
        ],
        None,
        None,
        None,
    )
}

fn in_inbox(t: &Tree, id: &str) -> bool {
    let LocalDaemonResponse::PersonInbox { cards, .. } = execute_person_inbox_request(
        &t.runtime,
        &crate::runtime::command::KernelCaller::default(),
    )
    .unwrap() else {
        panic!("expected the person's Inbox");
    };
    cards.iter().any(|card| card.card_id == id)
}

fn waiting_on_the_locked_screen(t: &Tree) -> u32 {
    lock_notification_summaries(
        &t.runtime,
        &crate::runtime::command::KernelCaller::default(),
        None,
    )
    .iter()
    .filter(|summary| summary.kind == LockNotificationKind::Notifications)
    .map(|summary| summary.count)
    .sum()
}

#[tokio::test]
async fn a_question_an_agent_holds_is_not_in_the_persons_inbox() {
    let t = tree(
        "inbox-held",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let mut answer = t
        .raise(question(
            "inbox-ask-held",
            &t.c,
            RuntimeInteractionLevel::Warning,
        ))
        .await;
    assert_eq!(t.decision_events(&t.p).len(), 1, "p holds it");
    assert!(
        !in_inbox(&t, "inbox-ask-held"),
        "p answers it, not the person"
    );
    assert_eq!(waiting_on_the_locked_screen(&t), 0);
    assert_eq!(
        t.session().interactions_listed_for(&t.g)[0].id(),
        "inbox-ask-held",
        "the card is in the top panel all the same"
    );
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.p, "inbox-ask-held", "green")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("green")
    );
    assert!(!in_inbox(&t, "inbox-ask-held"));

    // A card only the person may answer is theirs at once, whoever leads the asker.
    let _critical = t
        .raise(question(
            "inbox-ask-own",
            &t.c,
            RuntimeInteractionLevel::Critical,
        ))
        .await;
    assert!(in_inbox(&t, "inbox-ask-own"));
    assert_eq!(waiting_on_the_locked_screen(&t), 1);
}

#[tokio::test]
async fn the_inbox_takes_the_question_when_it_is_passed_to_the_person() {
    let t = tree(
        "inbox-passed",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let _answer = t
        .raise(question(
            "inbox-ask-passed",
            &t.c,
            RuntimeInteractionLevel::Warning,
        ))
        .await;
    for holder in [&t.p, &t.g] {
        assert!(!in_inbox(&t, "inbox-ask-passed"), "an agent holds it");
        let before = t.runtime.person_inbox_change_sequence();
        assert_eq!(
            t.runtime
                .pass_child_decision(&t.room, holder, "inbox-ask-passed")
                .await
                .unwrap(),
            ChildDecisionStatus::Passed
        );
        assert!(
            t.runtime.person_inbox_change_sequence() > before,
            "a new holder is told to the Inbox's followers"
        );
    }
    assert!(in_inbox(&t, "inbox-ask-passed"));
    assert_eq!(waiting_on_the_locked_screen(&t), 1);
}

#[tokio::test]
async fn the_inbox_takes_the_question_when_the_holders_stop() {
    let t = tree(
        "inbox-stopped",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let _answer = t
        .raise(question(
            "inbox-ask-stopped",
            &t.c,
            RuntimeInteractionLevel::Warning,
        ))
        .await;
    t.end_turn(&t.p).await;
    assert!(!in_inbox(&t, "inbox-ask-stopped"), "g holds it now");
    t.end_turn(&t.g).await;
    assert!(in_inbox(&t, "inbox-ask-stopped"));
}

#[tokio::test]
async fn a_question_whose_holder_can_never_be_woken_reaches_the_person() {
    let t = tree(
        "inbox-unwakeable",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    // g has stopped, so only p stands between the question and the person. p is between turns:
    // the question waits for p's next turn.
    t.end_turn(&t.g).await;
    t.end_turn_yielded(&t.p).await;
    let _answer = t
        .raise(question(
            "inbox-ask-unwoken",
            &t.c,
            RuntimeInteractionLevel::Warning,
        ))
        .await;
    assert!(
        !in_inbox(&t, "inbox-ask-unwoken"),
        "p is still being woken: {:?}",
        t.holder("inbox-ask-unwoken")
    );
    // Delivery gives up on p's wake (a signed-out account, a removed folder): it ends `failed`.
    let sequence = t.decision_events(&t.p)[0].sequence;
    t.runtime
        .owned
        .durable_state_store
        .agent_ledger_sql_for_test(&format!(
            "UPDATE agent_inbox SET payload=json_set(payload,'$.state','failed') WHERE sequence={sequence}"
        ));
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();

    assert_eq!(t.holder("inbox-ask-unwoken"), DecisionHolder::User);
    assert!(in_inbox(&t, "inbox-ask-unwoken"));
}

/// p is between turns and nobody above it can answer: c's question waits for p's next turn.
async fn a_question_waiting_for_p(
    label: &str,
    id: &str,
) -> (
    Tree,
    tokio::sync::oneshot::Receiver<PendingInteractionResolution>,
) {
    let t = tree(
        label,
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    t.end_turn(&t.g).await;
    t.end_turn_as(&t.p, false).await;
    let answer = t
        .raise(question(id, &t.c, RuntimeInteractionLevel::Warning))
        .await;
    assert!(!in_inbox(&t, id), "p is being woken");
    (t, answer)
}

async fn the_next_pass_gives_it_to_the_person(t: &Tree, id: &str) {
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    assert_eq!(t.holder(id), DecisionHolder::User);
    assert!(in_inbox(t, id));
}

#[tokio::test]
async fn a_question_expired_by_the_holders_deadline_reaches_the_person() {
    let id = "inbox-ask-deadline";
    let (t, _answer) = a_question_waiting_for_p("inbox-deadline", id).await;
    let owner = t.session().owner_user_id().to_owned();
    t.runtime
        .set_agent_deadline(
            &owner,
            crate::local::SetAgentDeadlineRequest {
                session_id: t.room.clone(),
                agent_id: t.p.clone(),
                deadline_ms: Some(crate::session::unix_epoch_ms() + 30),
            },
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    t.runtime
        .stop_one_deadline_agent(&t.room, &t.p)
        .await
        .unwrap();
    assert_eq!(t.decision_events(&t.p)[0].state, "expired");
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    // The stopped p reports to g, which starts work again: the question is g's to answer first.
    let g_tasks = t
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&t.room), Some(&t.g))
        .unwrap();
    assert_eq!(
        t.holder(id),
        DecisionHolder::Agent(t.g.clone()),
        "p={} g={} g's tasks: {:?}",
        t.p,
        t.g,
        g_tasks.iter().map(|task| &task.state).collect::<Vec<_>>()
    );
    assert_eq!(t.decision_events(&t.g).len(), 1, "g is told of it");
    t.end_turn(&t.g).await;
    assert_eq!(t.holder(id), DecisionHolder::User);
    assert!(in_inbox(&t, id));
}

#[tokio::test]
async fn a_question_whose_wake_a_restart_retired_reaches_the_person() {
    let id = "inbox-ask-restart";
    let (t, _answer) = a_question_waiting_for_p("inbox-restart", id).await;
    // What the restart's reconciliation does with a wake it will not send again.
    t.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Expire {
            room: t.room.clone(),
            agent: t.p.clone(),
            sequence: t.decision_events(&t.p)[0].sequence,
        })
        .unwrap();
    the_next_pass_gives_it_to_the_person(&t, id).await;
}

#[tokio::test]
async fn a_question_whose_holder_was_archived_reaches_the_person() {
    let id = "inbox-ask-archived";
    let (t, _answer) = a_question_waiting_for_p("inbox-archived", id).await;
    {
        let app = t.app.lock().await;
        app.agents()
            .archive_agent(&t.p, true, &mut app.sessions_mut())
            .unwrap();
    }
    the_next_pass_gives_it_to_the_person(&t, id).await;
}

#[tokio::test]
async fn a_question_whose_holder_is_gone_reaches_the_person() {
    let id = "inbox-ask-gone";
    let (t, _answer) = a_question_waiting_for_p("inbox-gone", id).await;
    {
        let app = t.app.lock().await;
        app.agents()
            .destroy_agent(&t.p, &mut app.sessions_mut())
            .unwrap();
    }
    the_next_pass_gives_it_to_the_person(&t, id).await;
}

#[tokio::test]
async fn a_question_whose_holders_room_ended_reaches_the_person() {
    let id = "inbox-ask-ended";
    let t = tree(
        "inbox-ended",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    // The asker works in another Room, under p.
    let (other, child) =
        super::wake_text::spawn_cross_room_child(&t, "inbox-ended-child", &t.p).await;
    t.end_turn(&t.g).await;
    t.end_turn_as(&t.p, false).await;
    let _answer = t
        .runtime
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &other,
            question(id, &child, RuntimeInteractionLevel::Warning),
        )
        .await
        .unwrap();
    assert!(!in_inbox(&t, id), "p is being woken");
    t.runtime
        .owned
        .session_store
        .write()
        .end_session(&t.room)
        .unwrap();
    the_next_pass_gives_it_to_the_person(&t, id).await;
}

#[tokio::test]
async fn a_question_moves_up_from_a_holder_that_may_not_answer_it() {
    let id = "inbox-ask-blocked-holder";
    let t = tree(
        "inbox-may-not",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let _answer = t
        .raise(question(id, &t.c, RuntimeInteractionLevel::Warning))
        .await;
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    assert_eq!(t.holder(id), DecisionHolder::Agent(t.p.clone()), "p may");
    // p now waits for an answer of its own, so it may not answer c's.
    let _own = t
        .raise(question(
            "inbox-ask-blocked-holder-own",
            &t.p,
            RuntimeInteractionLevel::Warning,
        ))
        .await;
    t.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    assert_eq!(t.holder(id), DecisionHolder::Agent(t.g.clone()));
    assert!(!in_inbox(&t, id), "g answers it now");
}

async fn cards_asking_in_the_room_list(
    t: &Tree,
    summaries: &crate::runtime::room_list_projection::RoomListSessionSummaryProjectionStore,
) -> usize {
    crate::runtime::room_list_control::projected_room_list_snapshot(
        &t.runtime,
        &t.runtime.owned.session_projection,
        summaries,
        Default::default(),
        t.runtime.owned.config_projection.clone(),
        Default::default(),
        crate::session::DEFAULT_LOCAL_USER_ID,
    )
    .await
    .unwrap()
    .sessions
    .iter()
    .find(|session| session.id == t.room)
    .expect("the Room is listed")
    .activity
    .pending_interaction_count
}

#[tokio::test]
async fn the_room_list_asks_for_the_person_only_once_the_question_is_theirs() {
    let id = "inbox-ask-listed";
    let t = tree(
        "inbox-room-list",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let summaries = Default::default();
    let _answer = t
        .raise(question(id, &t.c, RuntimeInteractionLevel::Warning))
        .await;
    t.runtime.owned.session_projection.update_list(vec![t
        .runtime
        .owned
        .session_snapshot(&t.room)
        .unwrap()]);
    assert_eq!(
        cards_asking_in_the_room_list(&t, &summaries).await,
        0,
        "p answers it"
    );
    for holder in [&t.p, &t.g] {
        t.runtime
            .pass_child_decision(&t.room, holder, id)
            .await
            .unwrap();
    }
    assert_eq!(cards_asking_in_the_room_list(&t, &summaries).await, 1);
}

fn set_hidden(t: &Tree, agent: &str, hidden: bool) {
    let before = t.runtime.person_inbox_change_sequence();
    t.runtime
        .hide_agent_in_session(
            &crate::local::HideAgentRequest {
                session_id: t.room.clone(),
                agent_id: agent.into(),
                hidden,
            },
            t.session().owner_user_id(),
        )
        .unwrap();
    assert!(
        t.runtime.person_inbox_change_sequence() > before,
        "the Inbox's followers are told"
    );
}

#[tokio::test]
async fn a_question_asked_under_a_hidden_leading_agent_is_in_the_inbox_at_once() {
    let id = "inbox-ask-hidden-before";
    let t = tree(
        "inbox-hidden-before",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    set_hidden(&t, &t.g, true);
    let _answer = t
        .raise(question(id, &t.c, RuntimeInteractionLevel::Warning))
        .await;
    assert_eq!(t.holder(id), DecisionHolder::Agent(t.p.clone()));
    assert!(in_inbox(&t, id), "its card stands in a hidden panel");
    assert_eq!(waiting_on_the_locked_screen(&t), 1);
}

#[tokio::test]
async fn hiding_the_panel_of_a_held_question_lists_it_and_showing_it_takes_it_back() {
    let id = "inbox-ask-hidden-held";
    let t = tree(
        "inbox-hidden-held",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let summaries = Default::default();
    let _answer = t
        .raise(question(id, &t.c, RuntimeInteractionLevel::Warning))
        .await;
    t.runtime.owned.session_projection.update_list(vec![t
        .runtime
        .owned
        .session_snapshot(&t.room)
        .unwrap()]);
    // The card stands in g's panel: hiding p, which holds the question, takes nothing out of sight.
    set_hidden(&t, &t.p, true);
    assert!(!in_inbox(&t, id));
    for hidden in [true, false, true] {
        set_hidden(&t, &t.g, hidden);
        assert_eq!(t.holder(id), DecisionHolder::Agent(t.p.clone()));
        assert_eq!(in_inbox(&t, id), hidden);
        assert_eq!(waiting_on_the_locked_screen(&t), u32::from(hidden));
        assert_eq!(
            cards_asking_in_the_room_list(&t, &summaries).await,
            usize::from(hidden)
        );
    }
}

#[tokio::test]
async fn the_agent_still_answers_a_question_listed_because_its_panel_is_hidden() {
    let id = "inbox-ask-hidden-answered";
    let t = tree(
        "inbox-hidden-answered",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let summaries = Default::default();
    let mut answer = t
        .raise(question(id, &t.c, RuntimeInteractionLevel::Warning))
        .await;
    set_hidden(&t, &t.g, true);
    assert!(in_inbox(&t, id));
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.p, id, "green")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("green")
    );
    assert!(!in_inbox(&t, id));
    assert_eq!(waiting_on_the_locked_screen(&t), 0);
    assert!(t.session().active_interactions().is_empty());
    t.runtime.owned.session_projection.update_list(vec![t
        .runtime
        .owned
        .session_snapshot(&t.room)
        .unwrap()]);
    assert_eq!(cards_asking_in_the_room_list(&t, &summaries).await, 0);
}

#[tokio::test]
async fn an_agents_answer_after_the_persons_changes_nothing() {
    let id = "inbox-ask-hidden-person";
    let t = tree(
        "inbox-hidden-person",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let mut answer = t
        .raise(question(id, &t.c, RuntimeInteractionLevel::Warning))
        .await;
    set_hidden(&t, &t.g, true);
    assert!(in_inbox(&t, id));
    t.runtime
        .resolve_runtime_interaction(&t.room, id, "green", None)
        .await
        .unwrap();
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.p, id, "yellow")
            .await
            .unwrap(),
        ChildDecisionStatus::SettledByUser
    );
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("green")
    );
    assert!(!in_inbox(&t, id));
}

#[tokio::test]
async fn hiding_the_sub_agents_lists_a_question_whose_panel_goes_with_them() {
    let id = "inbox-ask-hidden-subs";
    let t = tree(
        "inbox-hidden-subs",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    // The asker works in another Room, under p: its card stands in its own panel there.
    let (other, child) =
        super::wake_text::spawn_cross_room_child(&t, "inbox-hidden-subs-child", &t.p).await;
    let _answer = t
        .runtime
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &other,
            question(id, &child, RuntimeInteractionLevel::Warning),
        )
        .await
        .unwrap();
    assert!(!in_inbox(&t, id), "p answers it");
    for hidden in [true, false] {
        let before = t.runtime.person_inbox_change_sequence();
        let affected = t
            .runtime
            .hide_sub_agents_in_session(
                &crate::local::HideSubAgentsRequest {
                    session_id: t.room.clone(),
                    agent_id: t.g.clone(),
                    hidden,
                },
                t.session().owner_user_id(),
            )
            .unwrap();
        assert!(affected.contains(&child));
        assert!(t.runtime.person_inbox_change_sequence() > before);
        assert_eq!(in_inbox(&t, id), hidden);
    }
}
