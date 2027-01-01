// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A blocked task is status, not a card: the agent's row names what it owes and the command that
//! settles it, the parent that spawned the agent is told with one `child_blocked` event, and
//! `agent resume` / `agent resume cancel` (the person or an agent above) resume or cancel it.
//! Tree: g (room agent) -> p -> c.
use super::*;
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, AgentWake, ExecutionState};

const INVALID_TURN_END: &str = "Repeated invalid turn end; owner must resume or cancel";

fn timer(task: &AgentTaskExecution, id: &str) -> AgentWake {
    let now = crate::session::unix_epoch_ms();
    serde_json::from_value(serde_json::json!({
        "id": id, "task_id": task.task_id, "room_id": task.room_id, "agent_id": task.agent_id,
        "registration_id": format!("completion-{id}"), "kind": "timer", "label": "wait for review",
        "state": "scheduled", "created_at_ms": now, "verified_at_ms": null,
        "next_due_ms": now + 3_600_000, "interval_ms": null, "command": [],
        "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
        "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
        "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null, "alerted_sequence": null
    }))
    .unwrap()
}

impl Tree {
    /// `agent`'s admitted turn begins, arms a timer it never waits on and is blocked with `reason`.
    fn blocked_task_of(&self, agent: &str, reason: &str) -> AgentTaskExecution {
        let task = self.working_task_of(agent);
        let store = &self.runtime.owned.durable_state_store;
        store
            .agent_lifecycle(Operation::CreateWake {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                wake: timer(&task, "wake-blk"),
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Block {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                reason: reason.into(),
            })
            .unwrap();
        let task = store.agent_task(&task.task_id).unwrap().unwrap();
        assert_eq!(task.state, ExecutionState::Blocked);
        task
    }

    /// `agent`'s admitted turn begins its task.
    fn working_task_of(&self, agent: &str) -> AgentTaskExecution {
        let session = self.session();
        let prompt = session.active_prompt_for_agent(agent).unwrap().clone();
        let run = self
            .runtime
            .owned
            .provider_store
            .get_run_for_agent(&self.room, agent)
            .unwrap();
        let store = &self.runtime.owned.durable_state_store;
        store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: self.room.clone(),
                agent: agent.into(),
                prompt: prompt.id().into(),
                run: Some(run.id().into()),
                now: 1,
            })
            .unwrap();
        store
            .agent_tasks(Some(&self.room), Some(agent))
            .unwrap()
            .pop()
            .unwrap()
    }

    /// `from`'s working turn sends `to` an urgent message, and the kernel starts writing it into
    /// the provider as `prompt`: the row is submitting until its exact receipt.
    fn submitting_message(&self, from: &AgentTaskExecution, to: &str, prompt: &str) -> u64 {
        let store = &self.runtime.owned.durable_state_store;
        let Outcome::Event(message) = store
            .agent_lifecycle(Operation::Send {
                task: from.task_id.clone(),
                prompt: from.prompt_id.clone(),
                event: InboxEvent {
                    sequence: 0,
                    room_id: self.room.clone(),
                    agent_id: to.into(),
                    source_id: from.agent_id.clone(),
                    occurrence_id: format!("message-as-{prompt}"),
                    kind: "message".into(),
                    payload: serde_json::json!({"message": "status?"}),
                    urgent: true,
                    reply_requested: false,
                    state: "pending".into(),
                    prompt_id: None,
                    target_prompt_id: None,
                    provider_run_id: None,
                    arrived_at_ms: None,
                    attempted_at_ms: None,
                    submit_epoch: None,
                    resumed_at_ms: None,
                },
            })
            .unwrap()
        else {
            panic!("event")
        };
        store
            .agent_lifecycle(Operation::Attempt {
                room: self.room.clone(),
                agent: to.into(),
                sequence: message.sequence,
                prompt: prompt.into(),
                target: None,
                run: None,
                now: crate::session::unix_epoch_ms(),
                work: None,
                through: message.sequence,
            })
            .unwrap();
        message.sequence
    }

    fn blocked_card_id(task: &AgentTaskExecution) -> String {
        format!("work-blocked-{}-{}", task.task_id, task.blocked_revision)
    }

    fn blocked_events(&self, agent: &str) -> Vec<InboxEvent> {
        self.runtime
            .owned
            .durable_state_store
            .agent_inbox(&self.room, agent, 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "child_blocked")
            .collect()
    }

    /// The agent's row as a client reads it: the projected task with what unblocks it.
    fn row_task(&self, task: &AgentTaskExecution) -> AgentTaskExecution {
        self.runtime
            .owned
            .session_snapshot(&self.room)
            .unwrap()
            .agent_tasks()
            .iter()
            .find(|projected| projected.task_id == task.task_id)
            .cloned()
            .expect("the row shows the task")
    }

    /// No card of the room is about this task.
    fn assert_no_card(&self, task: &AgentTaskExecution) {
        let cards = self
            .session()
            .active_interactions()
            .iter()
            .map(|card| card.id().to_owned())
            .collect::<Vec<_>>();
        assert!(
            cards.iter().all(|id| !id.contains(&task.task_id)),
            "{cards:?}"
        );
        assert!(
            self.session()
                .active_interactions()
                .iter()
                .all(|card| card.title() != Some("Agent needs your action")),
            "no generic card"
        );
    }
}

#[tokio::test]
async fn a_blocked_helper_tells_its_parent_what_it_owes_and_raises_no_card() {
    let t = tree(
        "blocked-card-parent",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.c, INVALID_TURN_END);
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    // The sweep runs again: the parent is told once.
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();

    t.assert_no_card(&task);
    assert!(
        t.panels().is_empty(),
        "the person is shown nothing: {:?}",
        t.panels()
    );
    let events = t.blocked_events(&t.p);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["needs_answer"], false);
    assert!(events[0].payload["wake_summary"]
        .as_str()
        .unwrap()
        .ends_with(": blocked with work pending"));
    assert_eq!(events[0].payload["child_task_id"], task.task_id);
    assert_ne!(events[0].state, "expired", "the parent hears of it");
    let unblock = events[0].payload["unblock"].as_str().unwrap();
    for named in ["wake-blk", "wait for review", "chariox.events.cancel_wake"] {
        assert!(unblock.contains(named), "{named} in {unblock}");
    }
    assert_eq!(events[0].payload["resume_command"], "agent resume c");
    assert_eq!(events[0].payload["cancel_command"], "agent resume cancel c");
    assert!(t.blocked_events(&t.g).is_empty(), "only the parent is told");
    assert!(t.decision_events(&t.p).is_empty(), "no decision to answer");

    // The row says the same.
    let row = t.row_task(&task);
    assert_eq!(row.state, ExecutionState::Blocked);
    let unblock = row.unblock.expect("the row names what unblocks it");
    assert!(unblock.steps.contains("wake-blk"), "{}", unblock.steps);
    assert_eq!(unblock.resume_command, "agent resume c");
    assert_eq!(unblock.cancel_command, "agent resume cancel c");
}

#[tokio::test]
async fn the_parent_stopping_a_blocked_helper_ends_it_and_its_timer() {
    let t = tree(
        "blocked-card-cancel",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.c, INVALID_TURN_END);
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();

    let ended = settle(
        &t,
        &task,
        Some(&t.p),
        crate::local::UsageLimitStopAction::Cancel,
    )
    .await;

    assert_eq!(ended.state, ExecutionState::Cancelled);
    let store = &t.runtime.owned.durable_state_store;
    assert_eq!(
        store.agent_wake("wake-blk").unwrap().unwrap().state,
        "cancelled"
    );
}

/// Row 212 (owner decision): a parent's stop of its blocked child is an agent cancel. It ends the
/// task, not the child, so the parent's next message runs without waiting for the owner.
#[tokio::test]
async fn the_parents_stop_of_a_blocked_child_lets_its_next_message_run() {
    use crate::durable_state::agent_lifecycle::{occurrence, Outcome};
    let t = tree(
        "blocked-card-parent-stop-message",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.c, INVALID_TURN_END);
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();

    let ended = settle(
        &t,
        &task,
        Some(&t.p),
        crate::local::UsageLimitStopAction::Cancel,
    )
    .await;

    assert_eq!(ended.state, ExecutionState::Cancelled);
    assert!(!ended.stopped_by_owner(), "{}", ended.reason);
    // The stopped turn ends; the child is idle.
    if t.session().active_prompt_for_agent(&t.c).is_some() {
        t.runtime
            .end_agent_turn_for_tests(&t.room, &t.c, true)
            .await
            .unwrap();
    }
    let store = &t.runtime.owned.durable_state_store;
    let Outcome::Event(event) = store
        .agent_lifecycle(Operation::Occur({
            let mut message = occurrence(
                &t.room,
                &t.c,
                &t.p,
                "message-after-parent-stop",
                "message",
                serde_json::json!({"message":"Try the other branch"}),
            );
            message.urgent = true;
            message
        }))
        .unwrap()
    else {
        panic!("message recorded")
    };
    t.runtime.deliver_agent_inbox(&t.room, &t.c).await.unwrap();
    let prompt = format!("agent-event-{}-{}", t.c, event.sequence);
    assert!(
        store
            .agent_event_for_prompt(&t.room, &t.c, &prompt)
            .unwrap()
            .is_some(),
        "the parent's stop ended the task, not the child: its next message runs"
    );
}

#[tokio::test]
async fn the_owners_card_stop_of_a_blocked_child_holds_its_messages() {
    let t = tree(
        "blocked-card-owner-stop-holds",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.c, INVALID_TURN_END);
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();

    let ended = settle(&t, &task, None, crate::local::UsageLimitStopAction::Cancel).await;

    assert_eq!(ended.state, ExecutionState::Cancelled);
    assert!(ended.stopped_by_owner(), "{}", ended.reason);
}

#[tokio::test]
async fn row2981_an_assistants_own_question_does_not_send_its_lanes_question_to_the_person() {
    use crate::runtime::state::decision_holder::DecisionHolder;

    let t = tree(
        "assistant-two-questions",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let mut room = t.session();
    room.set_hidden(true);
    room.set_assistant(Some(crate::session::SessionAssistant::new(
        "Assistant".into(),
    )));
    t.runtime.owned.session_store.restore_session(room);
    let mut questions = Vec::new();
    for agent in [&t.g, &t.p] {
        let task = t.working_task_of(agent);
        let Outcome::Task(blocked) = t
            .runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::BlockForQuestion {
                task: task.task_id,
                prompt: task.prompt_id,
                reason: format!("Which branch for {agent}?"),
                reply: None,
            })
            .unwrap()
        else {
            panic!("expected a blocked question");
        };
        questions.push(Tree::blocked_card_id(&blocked));
        t.runtime
            .ensure_task_owner_interaction(blocked)
            .await
            .unwrap();
    }
    let own = &questions[0];
    let child = &questions[1];
    assert_eq!(t.holder(own), DecisionHolder::User);
    assert_eq!(t.holder(child), DecisionHolder::Agent(t.g.clone()));
    let events = t.decision_events(&t.g);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload["interaction_id"], child.as_str());
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.g, child, "Use main")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    assert_eq!(t.holder(own), DecisionHolder::User);
    assert!(t
        .session()
        .active_interactions()
        .iter()
        .any(|card| card.id() == own));
}

#[tokio::test]
async fn row2981_an_open_assistant_popup_does_not_displace_a_childs_popup() {
    use crate::runtime::state::decision_holder::DecisionHolder;

    let t = tree(
        "assistant-two-popups",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let mut room = t.session();
    room.set_hidden(true);
    room.set_assistant(Some(crate::session::SessionAssistant::new(
        "Assistant".into(),
    )));
    t.runtime.owned.session_store.restore_session(room);
    let own = t.ask_through_popup(&t.g).await;
    let child = t.ask_through_popup(&t.p).await;
    assert_eq!(t.holder(&own), DecisionHolder::User);
    assert_eq!(t.holder(&child), DecisionHolder::Agent(t.g.clone()));
    assert_eq!(t.decision_events(&t.g).len(), 1);
}

#[tokio::test]
async fn dismissing_a_blocked_question_keeps_its_task_and_inbox_card() {
    let t = tree(
        "blocked-question-dismiss",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.working_task_of(&t.g);
    let store = &t.runtime.owned.durable_state_store;
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Which branch should I use?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let id = Tree::blocked_card_id(&task);
    assert_eq!(
        t.session()
            .active_interactions()
            .iter()
            .find(|card| card.id() == id)
            .unwrap()
            .choice("dismiss")
            .unwrap()
            .label(),
        "Dismiss"
    );
    // Row 816: the card names the agent's wait; the kernel's ledger word never shows.
    let card = t
        .session()
        .active_interactions()
        .iter()
        .find(|card| card.id() == id)
        .cloned()
        .unwrap();
    let stop = card.choice("stop").unwrap();
    assert!(
        stop.label().starts_with("Cancel ") && stop.label().ends_with(" wait"),
        "{}",
        stop.label()
    );
    // The card holds one wait: cancelling it ends that wait, not whatever else the agent does.
    let stop_says = stop.description().unwrap_or_default();
    assert!(
        stop_says.contains("this wait") && !stop_says.contains("idle"),
        "{stop_says}"
    );
    let mut visible = vec![card.title().unwrap_or_default(), card.message()];
    for choice in card.choices() {
        visible.extend([choice.label(), choice.description().unwrap_or_default()]);
    }
    let reply = card.custom_choice().unwrap();
    visible.extend([reply.label(), reply.description().unwrap_or_default()]);
    assert!(
        visible
            .iter()
            .all(|text| !text.to_lowercase().contains("task")),
        "{visible:?}"
    );

    let inbox_seq_before = t.runtime.person_inbox_change_sequence();
    let outcome = t
        .runtime
        .owned
        .resolve_runtime_interaction(&t.room, &id, "dismiss", None, Some("local"), false)
        .unwrap();
    assert_eq!(outcome, crate::local::InteractionOutcome::Dismissed);
    assert!(
        t.runtime.person_inbox_change_sequence() > inbox_seq_before,
        "dismissing a blocked-work question must notify PersonInbox subscribers"
    );
    assert!(t
        .runtime
        .owned
        .session_snapshot(&t.room)
        .unwrap()
        .active_interactions()
        .iter()
        .all(|card| card.id() != id));
    let crate::local::LocalDaemonResponse::PersonInbox { cards, .. } =
        crate::runtime::person_inbox::execute_person_inbox_request(
            &t.runtime,
            &crate::runtime::command::KernelCaller::default(),
        )
        .unwrap()
    else {
        panic!("expected the person's Inbox");
    };
    assert!(
        cards.iter().all(|card| card.card_id != id),
        "dismissing a blocked-work question closes the card in the person's Inbox too"
    );
    assert_eq!(store.agent_task(&task.task_id).unwrap().unwrap(), task);

    // Re-running owner interaction reconciliation after a kernel reload keeps the dismissed card closed.
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    assert!(t
        .runtime
        .owned
        .session_snapshot(&t.room)
        .unwrap()
        .active_interactions()
        .iter()
        .all(|card| card.id() != id));
    let crate::local::LocalDaemonResponse::PersonInbox { cards, .. } =
        crate::runtime::person_inbox::execute_person_inbox_request(
            &t.runtime,
            &crate::runtime::command::KernelCaller::default(),
        )
        .unwrap()
    else {
        panic!("expected the person's Inbox");
    };
    assert!(
        cards.iter().all(|card| card.card_id != id),
        "reloading/re-sweeping must not bring a dismissed card back to the Inbox"
    );

    // Meanwhile, an undismissed question card's Stop choice still cancels its task.
    let second_task = t.working_task_of(&t.p);
    let Outcome::Task(second_blocked) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: second_task.task_id.clone(),
            prompt: second_task.prompt_id.clone(),
            reason: "Second question to cancel with stop".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a second blocked task");
    };
    let second_id = Tree::blocked_card_id(&second_blocked);
    t.runtime
        .ensure_task_owner_interaction(second_blocked.clone())
        .await
        .unwrap();
    t.runtime
        .owned
        .resolve_runtime_interaction(&t.room, &second_id, "stop", None, Some("local"), false)
        .unwrap();
    for _ in 0..100 {
        if store
            .agent_task(&second_task.task_id)
            .unwrap()
            .unwrap()
            .state
            == ExecutionState::Cancelled
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        store
            .agent_task(&second_task.task_id)
            .unwrap()
            .unwrap()
            .state,
        ExecutionState::Cancelled
    );
    assert!(t
        .session()
        .active_interactions()
        .iter()
        .all(|card| card.id() != second_id));
}

/// The kernel before the work rename stored a blocked work's card as `task-blocked-…`. After the
/// upgrade it is still one card: recovery reopens it, the person answers it, and a stored copy of
/// it whose work has ended is withdrawn by the stale-card sweep.
#[tokio::test]
async fn a_blocked_question_stored_before_the_work_rename_stays_one_card_after_a_restart() {
    let t = tree(
        "blocked-question-pre-rename",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.working_task_of(&t.g);
    let store = &t.runtime.owned.durable_state_store;
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Which branch should I use?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let mut stored = serde_json::to_value(t.session()).unwrap();
    for card in stored["active_interactions"].as_array_mut().unwrap() {
        for key in ["id", "kernel_operation_id"] {
            if let Some(id) = card[key].as_str() {
                card[key] = id.replacen("work-blocked-", "task-blocked-", 1).into();
            }
        }
    }
    assert!(stored.to_string().contains("task-blocked-"));
    // A restart: the Room loads as the previous kernel stored it and no reply channel survives.
    let restart = || {
        t.runtime
            .owned
            .session_store
            .restore_session(serde_json::from_value(stored.clone()).unwrap());
        t.lose_reply_channels();
    };
    let cards = || {
        t.session()
            .active_interactions()
            .iter()
            .filter(|card| card.id().contains(&task.task_id))
            .map(|card| card.id().to_owned())
            .collect::<Vec<_>>()
    };
    let id = Tree::blocked_card_id(&task);

    restart();
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    assert_eq!(cards(), vec![id.clone()]);
    t.runtime
        .owned
        .retract_stale_task_owner_interactions(&t.room)
        .unwrap();
    assert_eq!(cards(), vec![id.clone()], "an open wait keeps its card");
    t.runtime
        .owned
        .resolve_runtime_interaction(&t.room, &id, "stop", None, Some("local"), false)
        .unwrap();
    for _ in 0..100 {
        if store.agent_task(&task.task_id).unwrap().unwrap().state == ExecutionState::Cancelled {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Cancelled
    );
    assert!(cards().is_empty());

    restart();
    assert_eq!(cards(), vec![id]);
    t.runtime
        .owned
        .retract_stale_task_owner_interactions(&t.room)
        .unwrap();
    assert!(
        cards().is_empty(),
        "the sweep withdraws the ended wait's card"
    );
}

/// Review 1868: a parent holds a blocked work's Question, and the kernel before the work rename
/// stored the card and the parent's urgent notice under `task-blocked-…`, with its "Stop <name>'s
/// task" choice, and the person renames the child while its Question waits. After the upgrade the
/// parent has the same notice, naming the card's new id and its wording under the child's new
/// name, and its answer settles that one card.
#[tokio::test]
async fn a_parents_notice_stored_before_the_work_rename_answers_the_one_card_after_a_restart() {
    let t = tree(
        "blocked-question-notice-pre-rename",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    t.begin_task(&t.g);
    t.begin_task(&t.p);
    let task = t.working_task_of(&t.c);
    let store = &t.runtime.owned.durable_state_store;
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Which branch should I use?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let id = Tree::blocked_card_id(&task);
    assert_eq!(t.holder(&id), DecisionHolder::Agent(t.p.clone()));
    let notices = t.decision_events(&t.p);
    assert_eq!(notices.len(), 1, "the parent holds it and is told");
    let cancel = |notice: &serde_json::Value| {
        notice["choices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|choice| choice["id"] == "stop")
            .unwrap()["label"]
            .clone()
    };
    let (sequence, state) = (notices[0].sequence, notices[0].state.clone());
    // What the previous kernel stored: the Room's card and the parent's notice under the old id,
    // both with the old wording of the stop choice.
    let old = |value: &str| value.replacen("work-blocked-", "task-blocked-", 1);
    let old_labels = |choices: &mut serde_json::Value| {
        let mut relabeled = 0;
        for choice in choices.as_array_mut().into_iter().flatten() {
            let label = match choice["label"].as_str().unwrap() {
                "Cancel wait" => "Stop task".to_owned(),
                label => match label
                    .strip_prefix("Cancel ")
                    .and_then(|label| label.strip_suffix("'s wait"))
                {
                    Some(name) => format!("Stop {name}'s task"),
                    None => continue,
                },
            };
            choice["label"] = label.into();
            relabeled += 1;
        }
        relabeled
    };
    let mut stored = serde_json::to_value(t.session()).unwrap();
    let mut relabeled = 0;
    for card in stored["active_interactions"].as_array_mut().unwrap() {
        for key in ["id", "kernel_operation_id"] {
            if let Some(id) = card[key].as_str() {
                card[key] = old(id).into();
            }
        }
        relabeled += old_labels(&mut card["choices"]);
    }
    assert_eq!(relabeled, 1, "the stored card has the old stop choice");
    let mut notice = serde_json::to_value(&notices[0]).unwrap();
    notice["occurrence_id"] = old(&notices[0].occurrence_id).into();
    notice["payload"]["interaction_id"] = old(&id).into();
    assert_eq!(old_labels(&mut notice["payload"]["choices"]), 1);
    let db = rusqlite::Connection::open(store.path()).unwrap();
    db.execute(
        "UPDATE agent_inbox SET occurrence_id=?1,payload=?2 WHERE sequence=?3",
        rusqlite::params![
            old(&notices[0].occurrence_id),
            notice.to_string(),
            notices[0].sequence as i64
        ],
    )
    .unwrap();
    // Simulate a database created before the rename migration ever ran.
    db.execute(
        "DELETE FROM durable_state_metadata WHERE owner_id=?1 AND metadata_key=?2",
        rusqlite::params![
            crate::durable_state::agent_lifecycle::INBOX_RENAME_MIGRATION_OWNER,
            crate::durable_state::agent_lifecycle::INBOX_RENAME_MIGRATION_KEY,
        ],
    )
    .unwrap();
    drop(db);
    t.runtime
        .alias_agent(
            &t.room,
            &t.c,
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some("c-renamed".into()),
        )
        .await
        .unwrap();
    // A restart: the store opens again, the Room loads as stored and no reply channel survives.
    crate::durable_state::DurableKernelStateStore::open(store.path().to_owned()).unwrap();
    t.runtime
        .owned
        .session_store
        .restore_session(serde_json::from_value(stored).unwrap());
    t.lose_reply_channels();
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();

    let notices = t.decision_events(&t.p);
    assert_eq!(
        notices.len(),
        1,
        "one notice after the upgrade: {notices:?}"
    );
    assert_eq!(notices[0].sequence, sequence, "the same notice");
    assert_eq!(notices[0].state, state);
    assert_eq!(notices[0].payload["interaction_id"], id.as_str());
    assert!(notices[0].occurrence_id.contains(&id));
    let reopened = t
        .session()
        .active_interactions()
        .iter()
        .find(|card| card.id() == id)
        .unwrap()
        .choices()
        .iter()
        .find(|choice| choice.id() == "stop")
        .unwrap()
        .label()
        .to_owned();
    assert_eq!(
        reopened,
        crate::session::question_cancel_label(Some("c-renamed"))
    );
    assert_eq!(
        cancel(&notices[0].payload),
        reopened.as_str(),
        "the notice names the wait as the reopened card does"
    );
    assert_eq!(notices[0].payload["child_alias"], "c-renamed");
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.p, &id, "Use main")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    assert!(t.all_closed(&t.p), "the parent's notice closes");
    assert!(t
        .session()
        .active_interactions()
        .iter()
        .all(|card| !card.id().contains(&task.task_id)));
}

#[tokio::test]
async fn the_person_resumes_or_cancels_a_blocked_task_and_an_unrelated_agent_cannot() {
    let t = tree(
        "blocked-card-person",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.c, INVALID_TURN_END);
    // Row 405: a same-owner peer settles it only within its own authority. One whose permission
    // is below c's is refused by the shared peer control check.
    let outsider = t
        .agent_at("outsider", None, AgentPermissionLevel::Required)
        .await;
    let refused = t
        .runtime
        .resolve_usage_limit_stop(
            &t.room,
            &t.c,
            "local",
            Some(&outsider),
            crate::local::UsageLimitStopAction::Cancel,
        )
        .await
        .expect_err("a peer below c's permission may not settle it");
    assert!(!refused.to_string().is_empty(), "{refused}");
    assert_eq!(
        t.runtime
            .owned
            .durable_state_store
            .agent_task(&task.task_id)
            .unwrap()
            .unwrap()
            .state,
        ExecutionState::Blocked
    );

    // The person, at the CLI, resumes it.
    let resumed = settle(
        &t,
        &task,
        None,
        crate::local::UsageLimitStopAction::ResumeWhenBack,
    )
    .await;
    assert_ne!(resumed.state, ExecutionState::Blocked, "{}", resumed.reason);
    // Nothing is left to settle: the command says so.
    let none = t
        .runtime
        .resolve_usage_limit_stop(
            &t.room,
            &t.c,
            "local",
            None,
            crate::local::UsageLimitStopAction::Cancel,
        )
        .await;
    assert!(none.is_err(), "no blocked task is left");
}

// Row 405: another of the owner's agents whose permission covers the target's settles a blocked
// task through the same peer control check as an agent above it.
#[tokio::test]
async fn an_authorized_peer_cancels_a_blocked_task() {
    let t = tree(
        "blocked-card-peer",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.c, INVALID_TURN_END);
    let peer = t.agent_at("peer", None, AgentPermissionLevel::Yolo).await;
    t.runtime
        .resolve_usage_limit_stop(
            &t.room,
            &t.c,
            "local",
            Some(&peer),
            crate::local::UsageLimitStopAction::Cancel,
        )
        .await
        .expect("an authorized peer cancels the blocked task");
    for _ in 0..100 {
        let state = t
            .runtime
            .owned
            .durable_state_store
            .agent_task(&task.task_id)
            .unwrap()
            .unwrap()
            .state;
        if state == ExecutionState::Cancelled {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the peer's cancel did not settle the blocked task");
}

/// `agent resume` / `agent resume cancel <agent> [--room R]` as the Room command sends it.
fn resume_request(
    room: &str,
    agent: &str,
    action: crate::local::UsageLimitStopAction,
) -> LocalDaemonRequest {
    LocalDaemonRequest::UpdateAgentConfig(crate::local::UpdateAgentConfigRequest {
        instructions: None,
        session_id: room.into(),
        agent_id: agent.into(),
        execution_mode: None,
        clear_execution_mode: false,
        permission_level: None,
        clear_permission_level: false,
        max_context_tokens: None,
        clear_max_context_tokens: false,
        workspace_id: None,
        clear_workspace_id: false,
        worktree_id: None,
        clear_worktree_id: false,
        usage_limit: Some(action),
        reason: None,
    })
}

impl Tree {
    /// A second Room of the same owner with one agent whose turn is admitted and blocked.
    async fn blocked_agent_in_another_room(
        &self,
        worktree: &crate::test_support::TestWorktree,
    ) -> (String, String, AgentTaskExecution) {
        let (room, agent) = {
            let mut app = self.app.lock().await;
            let (session, agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(worktree.session_request())
                .unwrap();
            crate::test_support::admit_room_test_turn(&mut app, session.id(), agent.id());
            (session.id().to_owned(), agent.id().to_owned())
        };
        let session = self.runtime.owned.session_snapshot(&room).unwrap();
        let prompt = session.active_prompt_for_agent(&agent).unwrap().clone();
        let run = self
            .runtime
            .owned
            .provider_store
            .get_run_for_agent(&room, &agent)
            .unwrap();
        let store = &self.runtime.owned.durable_state_store;
        store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: room.clone(),
                agent: agent.clone(),
                prompt: prompt.id().into(),
                run: Some(run.id().into()),
                now: 1,
            })
            .unwrap();
        let task = store
            .agent_tasks(Some(&room), Some(&agent))
            .unwrap()
            .pop()
            .unwrap();
        store
            .agent_lifecycle(Operation::Block {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                reason: INVALID_TURN_END.into(),
            })
            .unwrap();
        let task = store.agent_task(&task.task_id).unwrap().unwrap();
        assert_eq!(task.state, ExecutionState::Blocked);
        (room, agent, task)
    }
}

// Row 405: `agent resume` and `agent resume cancel` of a BLOCKED peer, as the Room command sends
// them (UpdateAgentConfig with the usage-limit action): admitted for a same-owner peer whose
// permission covers the target's, in this Room and in another Room of the owner; refused for a
// lower-permission peer and for another account's caller. Real blocked tasks, real settlement.
#[tokio::test]
async fn resume_and_cancel_of_a_blocked_peer_in_this_room_and_another() {
    use crate::local::UsageLimitStopAction::{Cancel, ResumeWhenBack};
    let t = tree(
        "blocked-card-peer-command",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let peer = t.agent_at("peer", None, AgentPermissionLevel::Yolo).await;
    let lower = t
        .agent_at("lower", None, AgentPermissionLevel::Required)
        .await;
    let state = |task: &AgentTaskExecution| {
        t.runtime
            .owned
            .durable_state_store
            .agent_task(&task.task_id)
            .unwrap()
            .unwrap()
            .state
    };

    // This Room: the command is admitted for the peer, refused for the lower one.
    let task = t.blocked_task_of(&t.c, INVALID_TURN_END);
    let command = resume_request(&t.room, &t.c, Cancel);
    assert!(t
        .runtime
        .authorize_room_agent_request(&peer, &command)
        .is_ok());
    assert!(t
        .runtime
        .authorize_room_agent_request(&lower, &command)
        .is_err());
    for refused in [&lower] {
        let error = t
            .runtime
            .resolve_usage_limit_stop(&t.room, &t.c, "local", Some(refused), Cancel)
            .await
            .expect_err("a lower-permission peer may not settle it");
        assert!(!error.to_string().is_empty(), "{error}");
    }
    // Another account's caller is refused by the owner check before any peer comparison.
    assert!(t
        .runtime
        .resolve_usage_limit_stop(&t.room, &t.c, "stranger", Some(&peer), Cancel)
        .await
        .is_err());
    assert_eq!(state(&task), ExecutionState::Blocked);
    // The peer resumes it (resume, not cancel).
    let resume = resume_request(&t.room, &t.c, ResumeWhenBack);
    assert!(t
        .runtime
        .authorize_room_agent_request(&peer, &resume)
        .is_ok());
    t.runtime
        .resolve_usage_limit_stop(&t.room, &t.c, "local", Some(&peer), ResumeWhenBack)
        .await
        .expect("an authorized peer resumes the blocked task");
    assert_ne!(state(&task), ExecutionState::Blocked);

    // Another Room of the same owner: the same two outcomes.
    let other_tree = crate::test_support::TestWorktree::new("blocked-card-peer-command-other");
    let (room, agent, task) = t.blocked_agent_in_another_room(&other_tree).await;
    let command = resume_request(&room, &agent, Cancel);
    assert!(t
        .runtime
        .authorize_room_agent_request(&peer, &command)
        .is_ok());
    assert!(t
        .runtime
        .authorize_room_agent_request(&lower, &command)
        .is_err());
    assert!(t
        .runtime
        .resolve_usage_limit_stop(&room, &agent, "local", Some(&lower), Cancel)
        .await
        .is_err());
    assert_eq!(state(&task), ExecutionState::Blocked);
    t.runtime
        .resolve_usage_limit_stop(&room, &agent, "local", Some(&peer), Cancel)
        .await
        .expect("an authorized peer cancels a blocked task in another Room");
    for _ in 0..100 {
        if state(&task) == ExecutionState::Cancelled {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the other-Room cancel did not settle the blocked task");
}

#[tokio::test]
async fn a_blocked_root_agent_shows_status_and_no_card_and_tells_nobody() {
    let t = tree(
        "blocked-card-root",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.g, INVALID_TURN_END);
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();

    t.assert_no_card(&task);
    assert!(t.blocked_events(&t.p).is_empty() && t.blocked_events(&t.g).is_empty());
    let unblock = t
        .row_task(&task)
        .unblock
        .expect("the row names the way out");
    assert!(unblock.steps.contains("wake-blk"), "{}", unblock.steps);
    assert!(
        unblock.resume_command.starts_with("agent resume "),
        "{}",
        unblock.resume_command
    );
}

#[tokio::test]
async fn correction_and_resume_name_the_obligation_label_and_actual_registration() {
    let t = tree(
        "blocked-instructions",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.c, INVALID_TURN_END);
    let owned = &t.runtime.owned;
    for text in [
        owned.task_correction_text(&task).unwrap(),
        owned.task_resume_text(&task, &task.reason).unwrap(),
    ] {
        assert!(text.contains("obligation wake-blk"), "{text}");
        assert!(text.contains("wait for review"), "{text}");
        assert!(
            text.contains(r#"chariox.events.cancel_wake with wake_id "wake-blk""#),
            "{text}"
        );
        assert!(
            text.contains(r#"registration_ids ["completion-wake-blk"]"#),
            "{text}"
        );
        assert!(text.contains("work_id and origin_prompt_id"), "{text}");
    }
    let resumed = owned.task_resume_text(&task, &task.reason).unwrap();
    assert!(
        resumed.contains("Its turn ended before its work was done")
            && resumed.contains("has now been resumed"),
        "{resumed}"
    );
    let mut settled = task;
    settled.obligations.clear();
    let text = owned.task_resume_text(&settled, "blocked").unwrap();
    assert!(
        text.contains("final answer") && !text.contains("chariox.events.yield"),
        "{text}"
    );
}

#[tokio::test]
async fn a_settling_obligation_names_its_exact_receipt_in_correction_and_resume() {
    let t = tree(
        "blocked-receipt",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.c, "Review the timer outcome before continuing");
    let store = &t.runtime.owned.durable_state_store;
    // The completion is beyond the first page of unrelated retained history.
    for index in 0..(crate::durable_state::agent_lifecycle::INBOX_PAGE + 2) {
        store
            .agent_lifecycle(Operation::Occur(
                crate::durable_state::agent_lifecycle::occurrence(
                    &t.room,
                    &t.c,
                    "unrelated",
                    &format!("old-{index}"),
                    "message",
                    serde_json::json!({}),
                ),
            ))
            .unwrap();
    }
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::SourceOutcome {
            room: t.room.clone(),
            source: "wake-blk".into(),
            occurrence: "timer-fired".into(),
            success: true,
            public_answer: None,
            now,
        })
        .unwrap();
    let task = store.agent_task(&task.task_id).unwrap().unwrap();
    let sequence: i64 = rusqlite::Connection::open(store.path())
        .unwrap()
        .query_row(
            "SELECT MAX(sequence) FROM agent_inbox WHERE source_id='wake-blk'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    for text in [
        t.runtime.owned.task_correction_text(&task).unwrap(),
        t.runtime
            .owned
            .task_resume_text(&task, &task.reason)
            .unwrap(),
    ] {
        assert!(
            text.contains("wait for review") && text.contains("chariox.events.inbox"),
            "{text}"
        );
        assert!(
            text.contains(&format!(
                "chariox.events.ack with sequence {} and handled:true",
                sequence
            )),
            "{text}"
        );
        assert!(!text.contains("chariox.events.yield"), "{text}");
    }
}

// Live (orchfix8, 11-16): the kernel expired the process outcome of a blocked task, the resumed
// turn was told to acknowledge "the reviewed receipt" without a sequence, guessed one that is not
// in its inbox and the card came back three times.
#[tokio::test]
async fn a_resumed_task_is_told_the_sequence_of_an_outcome_the_kernel_expired() {
    let t = tree(
        "blocked-expired-receipt",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.c, "Review the timer outcome before continuing");
    let store = &t.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::SourceOutcome {
            room: t.room.clone(),
            source: "wake-blk".into(),
            occurrence: "timer-fired".into(),
            success: true,
            public_answer: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let sequence: u64 = store
        .agent_inbox(&t.room, &t.c, 0)
        .unwrap()
        .iter()
        .find(|event| event.source_id == "wake-blk")
        .unwrap()
        .sequence;
    store
        .agent_lifecycle(Operation::Expire {
            room: t.room.clone(),
            agent: t.c.clone(),
            sequence,
        })
        .unwrap();
    let task = store.agent_task(&task.task_id).unwrap().unwrap();

    let text = t
        .runtime
        .owned
        .task_resume_text(&task, &task.reason)
        .unwrap();
    assert!(
        text.contains(&format!(
            "chariox.events.ack with sequence {sequence} and handled:true"
        )),
        "{text}"
    );

    // The named acknowledgement settles the obligation, so nothing is left to correct.
    store
        .agent_lifecycle(Operation::Ack {
            room: t.room.clone(),
            agent: t.c.clone(),
            sequence,
            handled: true,
            now: crate::session::unix_epoch_ms(),
            reader: None,
        })
        .unwrap();
    let settled = store.agent_task(&task.task_id).unwrap().unwrap();
    assert!(
        settled.obligations.iter().all(|o| !o.requires_resolution()),
        "{:?}",
        settled.obligations
    );
}

#[tokio::test]
async fn corrupt_completion_registrations_keep_the_parents_cancel_command() {
    let t = tree(
        "blocked-corrupt",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(
        &t.c,
        "Source registration is corrupt; restore the exact receipt or cancel",
    );
    let connection =
        rusqlite::Connection::open(t.runtime.owned.durable_state_store.path()).unwrap();
    connection
        .execute(
            "UPDATE agent_registrations SET payload='broken' WHERE task_id=?1",
            [&task.task_id],
        )
        .unwrap();
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let event = t.blocked_events(&t.p).pop().unwrap();
    let unblock = event.payload["unblock"].as_str().unwrap();
    assert!(
        unblock.contains("Recovery instructions could not be read")
            && unblock.contains("Cancel the agent's work"),
        "{unblock}"
    );
    assert_eq!(event.payload["cancel_command"], "agent resume cancel c");
}

/// Settles `task` with `agent resume` / `agent resume cancel` (by `caller`, an agent above, or the
/// person at the CLI when `None`) and returns the task once the owner action has settled it (left
/// Blocked, or failed visibly).
async fn settle(
    t: &Tree,
    task: &AgentTaskExecution,
    caller: Option<&str>,
    action: crate::local::UsageLimitStopAction,
) -> AgentTaskExecution {
    let _ = t
        .runtime
        .resolve_usage_limit_stop(&t.room, &task.agent_id, "local", caller, action)
        .await;
    let store = &t.runtime.owned.durable_state_store;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let now = store.agent_task(&task.task_id).unwrap().unwrap();
            let failed = t
                .runtime
                .agent_notices_for_test(&t.room, &task.agent_id)
                .iter()
                .any(|n| {
                    n.starts_with("Could not apply your choice: ")
                        && n.ends_with(". Check the latest card and try again.")
                });
            if now.state != ExecutionState::Blocked || failed {
                return now;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the owner's command must settle the task or fail visibly")
}

#[tokio::test]
async fn resume_is_not_refused_by_another_turns_unconfirmed_delivery() {
    let t = tree(
        "blocked-card-other-delivery",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.g, INVALID_TURN_END);
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    // A message for a later turn is on its way into the provider: its receipt is not in yet.
    let sender = t.working_task_of(&t.p);
    t.submitting_message(&sender, &t.g, "later-turn");

    let resumed = settle(
        &t,
        &task,
        None,
        crate::local::UsageLimitStopAction::ResumeWhenBack,
    )
    .await;

    assert_ne!(resumed.state, ExecutionState::Blocked, "{}", resumed.reason);
    let notices = t.runtime.agent_notices_for_test(&t.room, &t.g);
    assert!(
        notices
            .iter()
            .all(|n| !n.starts_with("Could not apply your choice: ")),
        "{notices:?}"
    );
}

#[tokio::test]
async fn a_refused_resume_says_why_on_the_agent() {
    let t = tree(
        "blocked-card-refused-resume",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.g, INVALID_TURN_END);
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    // The blocked turn's own wake is still on its way in: Resume must wait for its receipt.
    let sender = t.working_task_of(&t.p);
    t.submitting_message(&sender, &t.g, &task.prompt_id);

    settle(
        &t,
        &task,
        None,
        crate::local::UsageLimitStopAction::ResumeWhenBack,
    )
    .await;

    let notices = t.runtime.agent_notices_for_test(&t.room, &t.g);
    assert!(
        notices.iter().any(|n| {
            n.starts_with("Could not apply your choice: ")
                && n.contains("unconfirmed delivery")
                && n.ends_with(". Check the latest card and try again.")
        }),
        "the notice must name why the Resume did not take: {notices:?}"
    );
}

#[tokio::test]
async fn d1_dismissing_a_question_card_does_not_cancel_the_task() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let t = tree(
        "d1-dismiss",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.working_task_of(&t.g);
    let store = &t.runtime.owned.durable_state_store;
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Which branch should I use?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let id = Tree::blocked_card_id(&task);
    let outcome = t
        .runtime
        .owned
        .resolve_runtime_interaction(&t.room, &id, "dismiss", None, Some("local"), false)
        .unwrap();
    assert_eq!(outcome, crate::local::InteractionOutcome::Dismissed);
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Blocked,
        "Dismiss must not cancel the agent's question task"
    );
    // D3: any client reads the same session projection; the card is closed for everyone.
    assert!(t
        .runtime
        .owned
        .session_snapshot(&t.room)
        .unwrap()
        .active_interactions()
        .iter()
        .all(|card| card.id() != id));
}

/// Row 684 + Row 1023: Dismiss closes the card everywhere. The agent that held it no longer
/// does, so its decision event acknowledges by sequence instead of needing an answer.
#[tokio::test]
async fn a_dismissed_card_its_agent_held_acknowledges_once() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let t = tree(
        "d684-held-dismiss",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    t.begin_task(&t.g);
    t.begin_task(&t.p);
    let task = t.working_task_of(&t.c);
    let store = &t.runtime.owned.durable_state_store;
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Which snapshot should I delete?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let id = Tree::blocked_card_id(&task);
    assert_eq!(t.holder(&id), DecisionHolder::Agent(t.p.clone()));
    let sequence = t.decision_events(&t.p)[0].sequence;

    let outcome = t
        .runtime
        .owned
        .resolve_runtime_interaction(&t.room, &id, "dismiss", None, Some("local"), false)
        .unwrap();
    assert_eq!(outcome, crate::local::InteractionOutcome::Dismissed);

    assert!(
        !t.runtime
            .owned
            .pending_interactions
            .write()
            .contains_key(&id),
        "dismissed card is removed from pending interactions"
    );
    let acked = t
        .runtime
        .ack_agent_inbox(
            &t.room,
            &t.p,
            None,
            &serde_json::json!({"sequence": sequence, "handled": true}),
            1,
        )
        .await
        .expect("a dismissed card no longer needs its former holder's answer");
    assert_eq!(acked["acknowledged"], sequence);
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Blocked,
        "Dismiss must not cancel the child's task"
    );
}

/// A card dismissed while an agent held it stays closed after a restart and reopens no decision
/// for that agent or for the person's Inbox.
#[tokio::test]
async fn a_dismissed_card_stays_closed_after_a_restart() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let t = tree(
        "d684-dismiss-restart",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    t.begin_task(&t.g);
    t.begin_task(&t.p);
    let task = t.working_task_of(&t.c);
    let store = &t.runtime.owned.durable_state_store;
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Which snapshot should I keep?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let id = Tree::blocked_card_id(&task);
    assert_eq!(t.holder(&id), DecisionHolder::Agent(t.p.clone()));
    let outcome = t
        .runtime
        .owned
        .resolve_runtime_interaction(&t.room, &id, "dismiss", None, Some("local"), false)
        .unwrap();
    assert_eq!(outcome, crate::local::InteractionOutcome::Dismissed);
    let events = t.decision_events(&t.p);

    // The kernel restarts and reconciles blocked tasks: the dismissed card stays closed everywhere.
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();

    assert!(
        !t.runtime
            .owned
            .pending_interactions
            .write()
            .contains_key(&id),
        "restart must not reopen a dismissed card"
    );
    assert_eq!(
        t.decision_events(&t.p),
        events,
        "the restart opens no child decision for the former holder"
    );
    let crate::local::LocalDaemonResponse::PersonInbox { cards, .. } =
        crate::runtime::person_inbox::execute_person_inbox_request(
            &t.runtime,
            &crate::runtime::command::KernelCaller::default(),
        )
        .unwrap()
    else {
        panic!("expected the person's Inbox");
    };
    assert!(
        cards.iter().all(|card| card.card_id != id),
        "the dismissed card stays out of the person's Inbox after restart"
    );
}

/// D4 + Row 1023: a child's question card that its parents passed up to the person (`agent pass`)
/// is closed everywhere by the person's Dismiss, while the child's task keeps waiting.
#[tokio::test]
async fn d4_dismissing_a_passed_up_question_card_does_not_cancel_the_childs_task() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let t = tree(
        "d4-passed-dismiss",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    t.begin_task(&t.g);
    t.begin_task(&t.p);
    let task = t.working_task_of(&t.c);
    let store = &t.runtime.owned.durable_state_store;
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Which snapshot should I delete?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let id = Tree::blocked_card_id(&task);
    for holder in [&t.p, &t.g] {
        assert_eq!(t.holder(&id), DecisionHolder::Agent(holder.clone()));
        assert_eq!(
            t.runtime
                .pass_child_decision(&t.room, holder, &id)
                .await
                .unwrap(),
            ChildDecisionStatus::Passed
        );
    }
    assert_eq!(t.holder(&id), DecisionHolder::User);

    let outcome = t
        .runtime
        .owned
        .resolve_runtime_interaction(&t.room, &id, "dismiss", None, Some("local"), false)
        .unwrap();
    assert_eq!(outcome, crate::local::InteractionOutcome::Dismissed);
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Blocked,
        "the person's Dismiss must not cancel the child's task"
    );
    assert!(t
        .runtime
        .owned
        .session_snapshot(&t.room)
        .unwrap()
        .active_interactions()
        .iter()
        .all(|card| card.id() != id));
    let crate::local::LocalDaemonResponse::PersonInbox { cards, .. } =
        crate::runtime::person_inbox::execute_person_inbox_request(
            &t.runtime,
            &crate::runtime::command::KernelCaller::default(),
        )
        .unwrap()
    else {
        panic!("expected the person's Inbox");
    };
    assert!(
        cards.iter().all(|card| card.card_id != id),
        "the dismissed card is closed in the person's Inbox too"
    );
}

/// The agent's own question: the card's free-text box carries the label and placeholder the agent gave.
async fn question_card_custom_choice(
    label: &str,
    reply: Option<crate::durable_state::agent_lifecycle::QuestionReply>,
) -> crate::session::RuntimeInteractionCustomChoice {
    let t = tree(
        label,
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let working = t.working_task_of(&t.g);
    let crate::durable_state::agent_lifecycle::Outcome::Task(asked) = t
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: working.task_id.clone(),
            prompt: working.prompt_id.clone(),
            reason: "Which colour?".into(),
            reply,
        })
        .unwrap()
    else {
        panic!("task")
    };
    t.runtime
        .ensure_task_owner_interaction(asked.clone())
        .await
        .unwrap();
    t.session()
        .active_interactions()
        .iter()
        .find(|card| card.id() == Tree::blocked_card_id(&asked))
        .and_then(|card| card.custom_choice().cloned())
        .expect("the question has a free-text box")
}

#[tokio::test]
async fn a_question_card_shows_the_label_and_placeholder_the_agent_gave() {
    let custom = question_card_custom_choice(
        "question-label",
        Some(crate::durable_state::agent_lifecycle::QuestionReply {
            label: Some("Something else".into()),
            placeholder: Some("Another colour".into()),
        }),
    )
    .await;
    assert_eq!(custom.label(), "Something else");
    assert_eq!(custom.placeholder(), Some("Another colour"));
}

#[tokio::test]
async fn a_question_card_without_a_label_from_the_agent_has_a_plain_box() {
    let custom = question_card_custom_choice("question-plain", None).await;
    assert_eq!(custom.label(), "", "no fixed label of the kernel's own");
    assert_eq!(custom.placeholder(), None);
}

#[tokio::test]
async fn a_question_card_with_empty_label_and_placeholder_from_the_agent_has_a_plain_box() {
    let custom = question_card_custom_choice("question-empty", Some(Default::default())).await;
    assert_eq!(custom.label(), "");
    assert_eq!(custom.placeholder(), None);
}

/// The same question asked again (the same reason, or a new one) with another label and hint: the open card shows the new box.
async fn reasked_card_custom_choice(
    label: &str,
    new_reason: bool,
) -> (
    crate::session::RuntimeInteractionCustomChoice,
    crate::session::RuntimeInteractionCustomChoice,
) {
    use crate::durable_state::agent_lifecycle::QuestionReply;
    let t = tree(
        label,
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let working = t.working_task_of(&t.g);
    let ask = |reason: &str, text: &str| Operation::BlockForQuestion {
        task: working.task_id.clone(),
        prompt: working.prompt_id.clone(),
        reason: reason.into(),
        reply: Some(QuestionReply {
            label: Some(text.into()),
            placeholder: Some(format!("{text} hint")),
        }),
    };
    let store = &t.runtime.owned.durable_state_store;
    let card = |task: &AgentTaskExecution| {
        t.session()
            .active_interactions()
            .iter()
            .find(|card| card.id() == Tree::blocked_card_id(task))
            .and_then(|card| card.custom_choice().cloned())
            .expect("the question has a free-text box")
    };
    let crate::durable_state::agent_lifecycle::Outcome::Task(first) = store
        .agent_lifecycle(ask("Which colour?", "First label"))
        .unwrap()
    else {
        panic!("task")
    };
    t.runtime
        .ensure_task_owner_interaction(first.clone())
        .await
        .unwrap();
    let before = card(&first);
    let reason = if new_reason {
        "Which colour now?"
    } else {
        "Which colour?"
    };
    let crate::durable_state::agent_lifecycle::Outcome::Task(second) =
        store.agent_lifecycle(ask(reason, "Second label")).unwrap()
    else {
        panic!("task")
    };
    t.runtime
        .ensure_task_owner_interaction(second.clone())
        .await
        .unwrap();
    (before, card(&second))
}

#[tokio::test]
async fn asking_the_same_question_again_with_another_label_changes_the_open_card() {
    let (before, after) = reasked_card_custom_choice("reask-same", false).await;
    assert_eq!(before.label(), "First label");
    assert_eq!(after.label(), "Second label");
    assert_eq!(after.placeholder(), Some("Second label hint"));
}

#[tokio::test]
async fn asking_a_new_question_with_another_label_changes_the_open_card() {
    let (before, after) = reasked_card_custom_choice("reask-new", true).await;
    assert_eq!(before.label(), "First label");
    assert_eq!(after.label(), "Second label");
    assert_eq!(after.placeholder(), Some("Second label hint"));
}

/// A task blocked by a restart or a failure never raises a card, on any projection: it is status on
/// its row and an event to its parent, so no reply box or Resume / Cancel card ever appears.
#[tokio::test]
async fn a_recovery_task_raises_no_card_on_any_projection() {
    let t = tree(
        "recovery-no-card",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let task = t.blocked_task_of(&t.g, INVALID_TURN_END);
    for _ in 0..2 {
        t.runtime
            .ensure_task_owner_interaction(task.clone())
            .await
            .unwrap();
        t.assert_no_card(&task);
    }
}

// Row 638: `agent resume` / `agent resume cancel` on an agent whose only blocked task waits on its
// question names the question card and how the caller answers it; an agent the control check
// refuses still gets only that refusal.
#[tokio::test]
async fn resume_of_an_agent_waiting_on_its_question_names_the_card_and_how_to_answer_it() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    use crate::local::UsageLimitStopAction::{Cancel, ResumeWhenBack};
    let t = tree(
        "blocked-question-resume",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let peer = t.agent_at("peer", None, AgentPermissionLevel::Yolo).await;
    let lower = t
        .agent_at("lower", None, AgentPermissionLevel::Required)
        .await;
    let task = t.working_task_of(&t.g);
    let store = &t.runtime.owned.durable_state_store;
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Which branch should I use?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let id = Tree::blocked_card_id(&task);
    let refusal = |caller: Option<String>, action| {
        let runtime = &t.runtime;
        let (room, g) = (t.room.clone(), t.g.clone());
        async move {
            runtime
                .resolve_usage_limit_stop(&room, &g, "local", caller.as_deref(), action)
                .await
                .expect_err("a question is answered, not resumed")
                .to_string()
        }
    };
    for action in [ResumeWhenBack, Cancel] {
        let person = refusal(None, action.clone()).await;
        assert!(
            !person.contains("has no blocked task")
                && person.contains("Which branch should I use?")
                && !person.contains("agent answer")
                && person.contains(&format!("chariox interaction answer {id} ")),
            "{action:?}: {person}"
        );
        // The person holds the card: the peer answers through owner room reach.
        let peers = refusal(Some(peer.clone()), action.clone()).await;
        assert!(
            peers.contains("Which branch should I use?")
                && peers.contains(&format!("agent answer {id} <text> --room {}", t.room)),
            "{action:?}: {peers}"
        );
        let refused = refusal(Some(lower.clone()), action.clone()).await;
        assert!(!refused.contains(&id), "{action:?}: {refused}");
    }
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Blocked
    );
    // The named route answers it.
    t.runtime
        .owned
        .resolve_runtime_interaction(&t.room, &id, "reply", Some("main"), Some("local"), false)
        .unwrap();
    for _ in 0..100 {
        if store.agent_task(&task.task_id).unwrap().unwrap().state != ExecutionState::Blocked {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the answer did not reach the waiting task");
}

// Review of #1903: the refusal gives each agent a command it may run. The holder of the question
// card answers with `agent answer`; an agent the control check admits that does not hold the card
// reads `room cards <room>` and answers with `--room`. Each command runs as printed, through the
// Room command, as the agent it was given to.
#[tokio::test]
async fn resume_refusal_gives_each_agent_a_route_it_may_run() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let t = tree(
        "blocked-question-routes",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let peer = t.agent_at("peer", None, AgentPermissionLevel::Yolo).await;
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(t.app.clone(), 4);
    let runtime = router.runtime_state();
    let store = &runtime.owned.durable_state_store;
    let ask = |agent: String| {
        let (t, runtime) = (&t, &runtime);
        async move {
            let task = t.working_task_of(&agent);
            let Outcome::Task(task) = store
                .agent_lifecycle(Operation::BlockForQuestion {
                    task: task.task_id,
                    prompt: task.prompt_id,
                    reason: "Which branch should I use?".into(),
                    reply: None,
                })
                .unwrap()
            else {
                panic!("expected a blocked task");
            };
            runtime
                .ensure_task_owner_interaction(task.clone())
                .await
                .unwrap();
            task
        }
    };
    let run = |who: String, command: String| {
        let (router, app) = (&router, t.app.clone());
        let room = t.room.clone();
        async move {
            let token = app
                .lock()
                .await
                .providers()
                .get_run_for_agent(&room, &who)
                .unwrap()
                .runtime_mcp_auth_token()
                .unwrap()
                .to_owned();
            router
                .dispatch_authenticated_runtime_tool_call(
                    &token,
                    "chariox.room.run_command",
                    serde_json::json!({ "command": command }),
                )
                .await
                .unwrap()
        }
    };
    let refusal = |who: String, target: String| {
        let run = &run;
        async move {
            let result = run(who, format!("agent resume {target}")).await;
            assert!(
                !result.ok,
                "a question is answered, not resumed: {result:?}"
            );
            result.payload.to_string()
        }
    };
    // The commands the refusal recommends, with a reply filled in.
    let recommended = |refusal: &str| -> Vec<String> {
        refusal
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|command| {
                command.starts_with("room cards") || command.starts_with("agent answer")
            })
            .filter(|command| !command.contains(" stop"))
            .map(|command| command.replace("<text>", "main"))
            .collect()
    };
    let answered = |task: &AgentTaskExecution| {
        let task_id = task.task_id.clone();
        async move {
            for _ in 0..100 {
                if store.agent_task(&task_id).unwrap().unwrap().state != ExecutionState::Blocked {
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            false
        }
    };

    // c's question is held by its parent p: p gets the short command; g above it does not hold it
    // and gets the --room route.
    let task = ask(t.c.clone()).await;
    let id = Tree::blocked_card_id(&task);
    let above = refusal(t.g.clone(), t.c.clone()).await;
    assert!(
        above.contains(&format!("room cards {}", t.room))
            && above.contains(&format!("agent answer {id} <text> --room {}", t.room)),
        "{above}"
    );
    let holder = refusal(t.p.clone(), t.c.clone()).await;
    let commands = recommended(&holder);
    assert_eq!(commands, [format!("agent answer {id} main")], "{holder}");
    for command in commands {
        let result = run(t.p.clone(), command.clone()).await;
        assert_eq!(
            result.payload["response"]["status"], "answered",
            "{command}: {result:?}"
        );
    }
    assert!(
        answered(&task).await,
        "the holder's answer reached c's task"
    );

    // g's question is held by the person: the peer the control check admits gets the --room route.
    let task = ask(t.g.clone()).await;
    let id = Tree::blocked_card_id(&task);
    let refused = refusal(peer.clone(), t.g.clone()).await;
    let commands = recommended(&refused);
    assert_eq!(
        commands,
        [
            format!("room cards {}", t.room),
            format!("agent answer {id} main --room {}", t.room)
        ],
        "{refused}"
    );
    let listed = run(peer.clone(), commands[0].clone()).await;
    assert!(
        listed.ok
            && listed.payload["response"]["cards"]
                .as_array()
                .unwrap()
                .iter()
                .any(|card| card["id"] == id.as_str() && card["answerable"] == true),
        "{listed:?}"
    );
    let result = run(peer.clone(), commands[1].clone()).await;
    assert_eq!(
        result.payload["response"]["status"], "answered",
        "{result:?}"
    );
    assert!(answered(&task).await, "the peer's answer reached g's task");
}

// Review of #1903 (round 2): a route is offered only when the card-answer authorization admits
// the caller. A parent at Required permission controls its child but may not answer its card, so
// it gets no command (the `--room` answer it would have run is refused); a card that is not open
// yet gets no card command at all.
#[tokio::test]
async fn resume_refusal_offers_no_answer_route_the_card_authorization_refuses() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let t = tree(
        "blocked-question-refused-routes",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Required,
    )
    .await;
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(t.app.clone(), 4);
    let runtime = router.runtime_state();
    let store = &runtime.owned.durable_state_store;
    let run = |who: String, command: String| {
        let (router, app) = (&router, t.app.clone());
        let room = t.room.clone();
        async move {
            let token = app
                .lock()
                .await
                .providers()
                .get_run_for_agent(&room, &who)
                .unwrap()
                .runtime_mcp_auth_token()
                .unwrap()
                .to_owned();
            router
                .dispatch_authenticated_runtime_tool_call(
                    &token,
                    "chariox.room.run_command",
                    serde_json::json!({ "command": command }),
                )
                .await
                .unwrap()
        }
    };
    let task = t.working_task_of(&t.c);
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Which branch should I use?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    let id = Tree::blocked_card_id(&task);

    // Not open yet: no card command, and the Room it opens in.
    let early = run(t.p.clone(), format!("agent resume {}", t.c)).await;
    let early = early.payload.to_string();
    assert!(
        early.contains("not open yet") && !early.contains("agent answer") && !early.contains(&id),
        "{early}"
    );

    runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let refused = run(t.p.clone(), format!("agent resume {}", t.c)).await;
    assert!(!refused.ok, "{refused:?}");
    let refused = refused.payload.to_string();
    assert!(
        refused.contains("You may not answer this card")
            && !refused.contains("agent answer")
            && !refused.contains("room cards"),
        "{refused}"
    );
    // The route it was not given would have been refused.
    let denied = run(
        t.p.clone(),
        format!("agent answer {id} main --room {}", t.room),
    )
    .await;
    assert_ne!(
        denied.payload["response"]["status"], "answered",
        "{denied:?}"
    );
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Blocked
    );
}

// Review of #1903 (round 3): the answer rechecks the holder's current authority, so the short route
// needs it too. p holds c's question; lowering g above it to Required leaves p the recorded holder
// but no longer eligible: p gets no `agent answer` command, and the one it would have run is refused.
#[tokio::test]
async fn resume_refusal_offers_no_short_route_to_a_holder_that_lost_its_authority() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let t = tree(
        "blocked-question-lowered-holder",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(t.app.clone(), 4);
    let runtime = router.runtime_state();
    let store = &runtime.owned.durable_state_store;
    let run = |who: String, command: String| {
        let (router, app) = (&router, t.app.clone());
        let room = t.room.clone();
        async move {
            let token = app
                .lock()
                .await
                .providers()
                .get_run_for_agent(&room, &who)
                .unwrap()
                .runtime_mcp_auth_token()
                .unwrap()
                .to_owned();
            router
                .dispatch_authenticated_runtime_tool_call(
                    &token,
                    "chariox.room.run_command",
                    serde_json::json!({ "command": command }),
                )
                .await
                .unwrap()
        }
    };
    let task = t.working_task_of(&t.c);
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Which branch should I use?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let id = Tree::blocked_card_id(&task);
    let before = run(t.p.clone(), format!("agent resume {}", t.c)).await;
    let before = before.payload.to_string();
    assert!(
        before.contains(&format!("agent answer {id} <text>")),
        "{before}"
    );

    t.app
        .lock()
        .await
        .agents()
        .update_agent_config(
            &t.g,
            None,
            Some(Some(AgentPermissionLevel::Required)),
            None,
            None,
        )
        .unwrap();
    let after = run(t.p.clone(), format!("agent resume {}", t.c)).await;
    assert!(!after.ok, "{after:?}");
    let after = after.payload.to_string();
    assert!(
        !after.contains("You hold the card") && !after.contains("agent answer"),
        "{after}"
    );
    let denied = run(t.p.clone(), format!("agent answer {id} main")).await;
    assert_ne!(
        denied.payload["response"]["status"], "answered",
        "{denied:?}"
    );
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Blocked
    );
}

/// Row 1295: concurrent blocked question cards raised by one agent across turns and by peer
/// agents must all stay independent and open.
#[tokio::test]
async fn row1295_concurrent_blocked_question_cards_from_one_agent_stay_independent() {
    let t = tree(
        "row1295-blocked-independent",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let store = &t.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let ask_turn = |agent: &str, prompt: &str, reason: &str| {
        store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: t.room.clone(),
                agent: agent.into(),
                prompt: prompt.into(),
                run: None,
                now,
            })
            .unwrap();
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::BlockForQuestion {
                task: prompt.into(),
                prompt: prompt.into(),
                reason: reason.into(),
                reply: None,
            })
            .unwrap()
        else {
            panic!("expected blocked question task");
        };
        task
    };

    let first = ask_turn(&t.g, "row1295-turn-1", "First blocked question?");
    t.runtime
        .ensure_task_owner_interaction(first.clone())
        .await
        .unwrap();
    let other_agent = ask_turn(&t.p, "row1295-peer-turn-1", "Other agent question?");
    t.runtime
        .ensure_task_owner_interaction(other_agent.clone())
        .await
        .unwrap();
    let first_card = Tree::blocked_card_id(&first);
    let peer_card = Tree::blocked_card_id(&other_agent);

    let second = ask_turn(&t.g, "row1295-turn-2", "Second blocked question?");
    t.runtime
        .ensure_task_owner_interaction(second.clone())
        .await
        .unwrap();
    let second_card = Tree::blocked_card_id(&second);

    let active: Vec<String> = t
        .session()
        .active_interactions()
        .iter()
        .map(|card| card.id().to_owned())
        .collect();
    for id in [&first_card, &second_card, &peer_card] {
        assert!(
            active.contains(id),
            "question card {id} must stay open when an agent asks again: {active:?}"
        );
    }
    let first_after = store.agent_task(&first.task_id).unwrap().unwrap();
    assert_eq!(first_after.state, ExecutionState::Blocked);
    assert_eq!(
        first_after.owner_action,
        Some(crate::durable_state::agent_lifecycle::TaskOwnerAction::Question)
    );
}

#[tokio::test]
async fn row_788_parent_dismissing_child_question_reports_dismissed_keeps_wait_and_allows_inbox_ack(
) {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let t = tree(
        "r788-child-dismiss",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(t.app.clone(), 4);
    let runtime = router.runtime_state();
    let store = &runtime.owned.durable_state_store;
    let run = |who: String, command: String| {
        let (router, app) = (&router, t.app.clone());
        let room = t.room.clone();
        async move {
            let token = app
                .lock()
                .await
                .providers()
                .get_run_for_agent(&room, &who)
                .unwrap()
                .runtime_mcp_auth_token()
                .unwrap()
                .to_owned();
            router
                .dispatch_authenticated_runtime_tool_call(
                    &token,
                    "chariox.room.run_command",
                    serde_json::json!({ "command": command }),
                )
                .await
                .unwrap()
        }
    };
    let task = t.working_task_of(&t.c);
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Which release branch should I cut?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let id = Tree::blocked_card_id(&task);
    let events = t.decision_events(&t.p);
    assert_eq!(events.len(), 1);
    let choices = events[0].payload["choices"].as_array().unwrap();
    let dismiss_choice = choices
        .iter()
        .find(|choice| choice["id"] == "dismiss")
        .expect("child_decision must advertise honest dismiss choice id");
    assert_eq!(dismiss_choice["label"], "Dismiss");
    assert!(
        dismiss_choice["description"]
            .as_str()
            .is_some_and(|text| text.contains("keeps waiting")),
        "child_decision dismiss choice must describe that the agent keeps waiting: {dismiss_choice:?}"
    );
    let stop_choice = choices
        .iter()
        .find(|choice| choice["id"] == "stop")
        .expect("child_decision must keep stop choice separate");
    assert!(
        stop_choice["description"]
            .as_str()
            .is_some_and(|text| text.contains("End this wait")),
        "{stop_choice:?}"
    );
    assert!(
        events[0].payload["reply_description"]
            .as_str()
            .is_some_and(|text| text.contains("continues")),
        "{:?}",
        events[0].payload
    );

    let dismissed = run(t.p.clone(), format!("agent answer {id} dismiss")).await;
    assert!(dismissed.ok, "{dismissed:?}");
    assert_eq!(dismissed.payload["response"]["status"], "dismissed");
    assert_eq!(dismissed.payload["response"]["agent_waiting"], true);
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Blocked,
        "dismissing the card must leave the child's task waiting"
    );

    let acked = runtime
        .ack_agent_inbox(
            &t.room,
            &t.p,
            None,
            &serde_json::json!({ "sequence": events[0].sequence, "handled": true }),
            1,
        )
        .await
        .unwrap();
    assert_eq!(
        acked["skipped"].as_array().map(Vec::len).unwrap_or(0),
        0,
        "dismissed child_decision must never report needs_answer on ack: {acked:?}"
    );
}

#[tokio::test]
async fn row_788_terminal_respond_reports_dismissed_vs_answered_for_stop() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let t = tree(
        "r788-terminal-outcome",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let store = &t.runtime.owned.durable_state_store;
    let task = t.working_task_of(&t.g);
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id,
            prompt: task.prompt_id,
            reason: "Proceed with cleanup?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected a blocked task");
    };
    t.runtime
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    let first_id = Tree::blocked_card_id(&task);
    let dismiss_outcome = t
        .runtime
        .answer_terminal_runtime_interaction(
            &t.room,
            &first_id,
            "dismiss",
            None,
            Some("local"),
            None,
            None,
            Some(crate::local::KernelConnectionClass::Terminal),
        )
        .await
        .unwrap();
    assert_eq!(dismiss_outcome, crate::local::InteractionOutcome::Dismissed);
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Blocked
    );

    // A separate blocked question can be stopped cleanly; Stop reports Answered and ends the wait.
    let second_working = t.working_task_of(&t.p);
    let Outcome::Task(task2) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: second_working.task_id,
            prompt: second_working.prompt_id,
            reason: "Still waiting on cleanup confirmation?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("expected second blocked task");
    };
    t.runtime
        .ensure_task_owner_interaction(task2.clone())
        .await
        .unwrap();
    let second_id = Tree::blocked_card_id(&task2);
    let stop_outcome = t
        .runtime
        .answer_terminal_runtime_interaction(
            &t.room,
            &second_id,
            "stop",
            None,
            Some("local"),
            None,
            None,
            Some(crate::local::KernelConnectionClass::Terminal),
        )
        .await
        .unwrap();
    assert_eq!(stop_outcome, crate::local::InteractionOutcome::Answered);
    for _ in 0..100 {
        if store.agent_task(&task2.task_id).unwrap().unwrap().state != ExecutionState::Blocked {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_ne!(
        store.agent_task(&task2.task_id).unwrap().unwrap().state,
        ExecutionState::Blocked,
        "Stop must end the blocked wait"
    );
}
