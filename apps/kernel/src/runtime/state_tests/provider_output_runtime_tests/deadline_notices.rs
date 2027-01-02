// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! TL1 / TL2 / TL4: a time limit is announced before and after it ends, and what it does not
//! stop is said: a sub-agent keeps working and is told who hears it now.
use super::child_finished::team_with;

async fn set_deadline(team: &super::child_finished::Team, agent: &str, deadline_ms: u64) {
    let owner = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap()
        .owner_user_id()
        .to_string();
    team.runtime
        .set_agent_deadline(
            &owner,
            crate::local::SetAgentDeadlineRequest {
                session_id: team.room.clone(),
                agent_id: agent.to_string(),
                deadline_ms: Some(deadline_ms),
            },
        )
        .await
        .unwrap();
}

async fn tick_deadline_through_local_cleanup(
    team: &super::child_finished::Team,
    run_id: &str,
    now: u64,
) {
    let retry_until = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match team.runtime.tick_agent_deadlines(now).await {
            Ok(()) => return,
            Err(crate::error::DaemonError::PtyCleanup {
                provider_run_id,
                message,
            }) if provider_run_id == run_id
                && message
                    == "provider descendants have not exited; ownership retained for retry"
                && tokio::time::Instant::now() < retry_until =>
            {
                // The ticker retains the same reached limit until its provider is reaped.
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            Err(error) => panic!("deadline cleanup for {run_id} did not settle: {error}"),
        }
    }
}

fn kinds(team: &super::child_finished::Team, agent: &str) -> Vec<String> {
    team.runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, agent, 0)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect()
}

fn notices(team: &super::child_finished::Team, agent: &str) -> Vec<String> {
    team.runtime.agent_notices_for_test(&team.room, agent)
}

#[tokio::test]
async fn a_deadline_notice_requires_handled_for_single_and_bulk_ack() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    let team = team_with("deadline-explicit-handling", None, true).await;
    let store = &team.runtime.owned.durable_state_store;
    let Outcome::Event(event) = store
        .agent_lifecycle(Operation::Occur(occurrence(
            &team.room,
            &team.parent,
            "deadline:child",
            "100:ended",
            "child_time_limit_ended",
            serde_json::json!({"child_agent_id": team.child, "deadline_ms": 100}),
        )))
        .unwrap()
    else {
        panic!("deadline occurrence")
    };
    store
        .agent_lifecycle(Operation::MarkShown {
            room: team.room.clone(),
            agent: team.parent.clone(),
            sequences: vec![event.sequence],
            reader: None,
        })
        .unwrap();
    let bulk = team
        .runtime
        .ack_agent_inbox(
            &team.room,
            &team.parent,
            None,
            &serde_json::json!({"through": event.sequence}),
            11,
        )
        .await
        .unwrap();
    assert_eq!(bulk["acknowledged"], serde_json::json!([]));
    assert_eq!(bulk["skipped"][0]["reason"], "needs_handling");
    assert!(
        team.runtime
            .ack_agent_inbox(
                &team.room,
                &team.parent,
                None,
                &serde_json::json!({"sequence": event.sequence}),
                12,
            )
            .await
            .is_err(),
        "reading the notice is not handling it"
    );
    assert_eq!(
        store.agent_inbox(&team.room, &team.parent, 0).unwrap()[0].state,
        "pending"
    );
    team.runtime
        .ack_agent_inbox(
            &team.room,
            &team.parent,
            None,
            &serde_json::json!({"sequence": event.sequence, "handled": true}),
            13,
        )
        .await
        .unwrap();
    assert_eq!(
        store.agent_inbox(&team.room, &team.parent, 0).unwrap()[0].state,
        "handled"
    );
}

// TL1: the Room and the agent hear of a limit 10 minutes and 1 minute before it ends, once each.
#[tokio::test]
async fn a_limit_is_announced_ten_minutes_and_one_minute_ahead_once_each() {
    let team = team_with("deadline-warnings", None, true).await;
    let now = crate::session::unix_epoch_ms();
    set_deadline(&team, &team.parent, now + 9 * 60_000).await;
    for _ in 0..2 {
        team.runtime.tick_agent_deadlines(now).await.unwrap();
    }
    let ahead = notices(&team, &team.parent);
    assert_eq!(
        ahead
            .iter()
            .filter(|notice| notice.contains("ends in about 10 minutes"))
            .count(),
        1,
        "{ahead:?}"
    );
    assert!(
        ahead
            .iter()
            .any(|notice| notice.contains("`agent deadline")),
        "the warning says how to extend: {ahead:?}"
    );
    assert!(
        kinds(&team, &team.parent).contains(&"time_limit_warning".to_string()),
        "the agent hears of it while it has work"
    );
    // The last minute is a second warning, not a repeat.
    team.runtime
        .tick_agent_deadlines(now + 8 * 60_000 + 10_000)
        .await
        .unwrap();
    let last = notices(&team, &team.parent);
    assert_eq!(
        last.iter()
            .filter(|notice| notice.contains("ends in about 1 minute"))
            .count(),
        1,
        "{last:?}"
    );
    // An extension is a new limit: it is announced again when it comes near.
    set_deadline(&team, &team.parent, now + 9 * 60_000 + 30_000).await;
    team.runtime
        .tick_agent_deadlines(now + 9 * 60_000)
        .await
        .unwrap();
    assert_eq!(
        notices(&team, &team.parent)
            .iter()
            .filter(|notice| notice.contains("ends in about 1 minute"))
            .count(),
        2
    );
}

// Row 754 (D189, T1): a time limit is the parent agent's setting. An ended limit with work the
// agent owed tells the PARENT agent alone — one urgent event per ended limit that names the two
// things the parent can do — and the person's interaction list never sees a card for it. The
// sweep that retires the work re-reads the same occurrence: a reload or a restart hands the
// parent the one notice it still has (T6).
#[tokio::test]
async fn an_ended_limit_with_a_parent_tells_the_parent_agent_once_and_never_the_person() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    let team = team_with("deadline-parent-notice", None, true).await;
    let store = &team.runtime.owned.durable_state_store;
    // An urgent message queued to the child before the limit ends: an active turn takes it
    // first, so the delivery attempt is the one the ended limit refuses.
    let Outcome::Event(_queued) = store
        .agent_lifecycle(Operation::Occur({
            let mut message = occurrence(
                &team.room,
                &team.child,
                "queued-work",
                "m1",
                "message",
                serde_json::json!({"message":"queued before the limit ended"}),
            );
            message.urgent = true;
            message
        }))
        .unwrap()
    else {
        panic!("the message queues")
    };
    set_deadline(&team, &team.child, crate::session::unix_epoch_ms() - 1).await;
    // A delivery the ended limit refuses tells the parent first, with the extend command.
    let refused = team
        .runtime
        .deliver_agent_inbox(&team.room, &team.child)
        .await;
    assert!(
        refused
            .as_ref()
            .is_err_and(crate::error::is_agent_deadline_refusal),
        "{refused:?}"
    );
    // The sweep then retires the still-queued message; the notice stays the one occurrence.
    for _ in 0..2 {
        team.runtime
            .tick_agent_deadlines(crate::session::unix_epoch_ms())
            .await
            .unwrap();
    }
    let told: Vec<_> = store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "child_time_limit_ended")
        .collect();
    assert_eq!(told.len(), 1, "one notice per ended limit: {told:?}");
    assert!(told[0].urgent, "the notice reaches a running parent turn");
    assert_eq!(
        told[0].payload["child_agent_id"],
        serde_json::json!(team.child)
    );
    let message = told[0].payload["message"].as_str().unwrap();
    assert!(
        message.contains("time limit ended") && message.contains("`agent deadline"),
        "the notice names the extend command: {message}"
    );
    assert!(
        message.contains("or let it stay stopped"),
        "the notice says the parent may also do nothing: {message}"
    );
    // Row 2410: the open expired-deadline pane status is discoverable via ListOwnerInteractions
    // (still not a popup card in session.active_interactions()).
    let session = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let owner = session.owner_user_id().to_string();
    let status = session
        .active_interactions()
        .iter()
        .find(|item| item.related_agent_id() == Some(team.child.as_str()) && item.is_pane_status())
        .expect("child deadline pane status is open");
    assert_eq!(
        team.runtime
            .list_owner_interactions(&owner)
            .into_iter()
            .map(|card| card.interaction_id)
            .collect::<Vec<_>>(),
        vec![status.id().to_owned()],
        "ListOwnerInteractions surfaces the open expired deadline status"
    );
    // The sweep that retired the message re-read the same occurrence, never a second one.
    let again: Vec<_> = store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "child_time_limit_ended")
        .collect();
    assert_eq!(
        again.len(),
        1,
        "still one notice per ended limit: {again:?}"
    );
}

// A deadline ending needs no incoming message to tell the parent.
#[tokio::test]
async fn an_ended_limit_tells_the_parent_without_an_incoming_message() {
    for (label, settled, parent_running) in [
        ("deadline-running-parent", None, true),
        ("deadline-idle-parent", None, false),
        ("deadline-idle-child", Some(false), true),
    ] {
        let team = team_with(label, settled, parent_running).await;
        set_deadline(&team, &team.child, crate::session::unix_epoch_ms() - 1).await;
        for _ in 0..2 {
            tick_deadline_through_local_cleanup(
                &team,
                &team.child_run,
                crate::session::unix_epoch_ms(),
            )
            .await;
        }
        assert_eq!(
            kinds(&team, &team.parent)
                .iter()
                .filter(|kind| kind.as_str() == "child_time_limit_ended")
                .count(),
            1,
            "{label}: the parent hears once without a refused delivery or queued message"
        );
    }
}

// Row 754 (T3): a top-level agent has no parent to ask, so its ended limit tells no agent: the
// Room's stop notice is the whole story, and the owner's external agent may extend or clear the
// limit itself (D190b). No person card exists to clear.
#[tokio::test]
async fn an_ended_limit_without_a_parent_tells_no_agent_and_raises_no_card() {
    let team = team_with("deadline-orphan-notice", None, true).await;
    let parent_run = team
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&team.room, &team.parent)
        .expect("the running parent has its provider")
        .id()
        .to_string();
    set_deadline(&team, &team.parent, crate::session::unix_epoch_ms() - 1).await;
    for _ in 0..2 {
        tick_deadline_through_local_cleanup(&team, &parent_run, crate::session::unix_epoch_ms())
            .await;
    }
    let store = &team.runtime.owned.durable_state_store;
    assert!(
        store
            .agent_inbox(&team.room, &team.parent, 0)
            .unwrap()
            .into_iter()
            .all(|event| event.kind != "child_time_limit_ended"),
        "no parent to ask: no notice event"
    );
    let session = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let owner = session.owner_user_id().to_string();
    let status = session
        .active_interactions()
        .iter()
        .find(|item| item.related_agent_id() == Some(team.parent.as_str()) && item.is_pane_status())
        .expect("root deadline pane status is open");
    assert_eq!(
        team.runtime
            .list_owner_interactions(&owner)
            .into_iter()
            .map(|card| card.interaction_id)
            .collect::<Vec<_>>(),
        vec![status.id().to_owned()],
        "ListOwnerInteractions surfaces the open expired deadline status"
    );
    let room = notices(&team, &team.parent);
    assert!(
        room.iter()
            .any(|notice| notice.contains("time limit ended at")),
        "the Room notice is the whole story: {room:?}"
    );
}

// TL2 + TL4: the Room is told what stopped and what did not; the sub-agent goes on and learns
// that no agent above it runs.
#[tokio::test]
async fn a_reached_limit_says_what_stopped_and_leaves_the_sub_agent_told() {
    let team = team_with("deadline-reached-notice", None, true).await;
    set_deadline(&team, &team.parent, crate::session::unix_epoch_ms() + 30).await;
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    for _ in 0..2 {
        team.runtime
            .tick_agent_deadlines(crate::session::unix_epoch_ms())
            .await
            .unwrap();
    }
    let room = notices(&team, &team.parent);
    let ended = room
        .iter()
        .filter(|notice| notice.contains("time limit ended at"))
        .collect::<Vec<_>>();
    assert_eq!(ended.len(), 1, "told once: {room:?}");
    let text = ended[0];
    assert!(text.contains("Stopped:"), "{text}");
    assert!(text.contains("Its sub-agents were not stopped"), "{text}");
    assert!(
        text.contains("`agent deadline") && text.contains("then prompts it"),
        "the next step is named: {text}"
    );
    // The child is still working and was told its parent no longer hears it.
    assert_ne!(
        team.runtime
            .owned
            .provider_store
            .get_run(&team.child_run)
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    let told = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "parent_time_limit_ended")
        .expect("the child hears that its parent's limit ended");
    let message = told.payload["message"].as_str().unwrap();
    assert!(
        message.contains("You keep running") && message.contains("No agent above you runs now"),
        "{message}"
    );
}

// TL2: a cleanup that takes more than one tick still reports what the limit found to stop.
#[tokio::test]
async fn a_notice_after_a_cleanup_retry_still_names_what_the_limit_stopped() {
    let team = team_with("deadline-notice-retry", None, true).await;
    set_deadline(&team, &team.parent, crate::session::unix_epoch_ms() + 30).await;
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let deadline = team
        .runtime
        .owned
        .durable_state_store
        .agent_deadline(&team.room, &team.parent)
        .unwrap()
        .unwrap();
    // The first attempt reads the work and removes it, but does not finish: the next tick
    // finds the agent already empty.
    assert!(team
        .runtime
        .deadline_work_at_reach(&deadline)
        .active_prompt
        .is_some());
    team.runtime
        .stop_one_deadline_agent(&team.room, &team.parent)
        .await
        .unwrap();
    assert!(team
        .runtime
        .deadline_work(&team.room, &team.parent)
        .active_prompt
        .is_none());
    for _ in 0..2 {
        team.runtime
            .tick_agent_deadlines(crate::session::unix_epoch_ms())
            .await
            .unwrap();
    }
    let room = notices(&team, &team.parent);
    let ended = room
        .iter()
        .filter(|notice| notice.contains("time limit ended at"))
        .collect::<Vec<_>>();
    assert_eq!(ended.len(), 1, "told once: {room:?}");
    assert!(ended[0].contains("Stopped:"), "{}", ended[0]);
    assert!(!ended[0].contains("It had no running turn"), "{}", ended[0]);
}

// TL1 / TL4: a notice reaches an agent in the middle of its turn. An active turn takes only urgent
// rows, so the warning and the parent-ended notice must be the urgent front of the inbox.
#[tokio::test]
async fn time_limit_notices_are_urgent_so_an_active_turn_takes_them() {
    let team = team_with("deadline-notices-urgent", None, true).await;
    let now = crate::session::unix_epoch_ms();
    set_deadline(&team, &team.parent, now + 9 * 60_000).await;
    team.runtime.tick_agent_deadlines(now).await.unwrap();
    let store = &team.runtime.owned.durable_state_store;
    let warning = store
        .agent_urgent_delivery_front(&team.room, &team.parent)
        .unwrap()
        .expect("a warning waits for the active turn");
    assert_eq!(warning.kind, "time_limit_warning");
    assert!(
        warning.urgent,
        "the warning is delivered into the running turn"
    );

    // The parent's limit ends while its sub-agent works: the sub-agent hears of it in its turn.
    let deadline = crate::session::unix_epoch_ms();
    set_deadline(&team, &team.parent, deadline + 30).await;
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    team.runtime
        .tick_agent_deadlines(crate::session::unix_epoch_ms())
        .await
        .unwrap();
    let told = store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "parent_time_limit_ended")
        .expect("the sub-agent is told");
    assert!(told.urgent, "the parent-ended notice is urgent");
    assert_eq!(
        store
            .agent_urgent_delivery_front(&team.room, &team.child)
            .unwrap()
            .map(|event| event.sequence),
        Some(told.sequence),
        "an active turn of the sub-agent takes it first"
    );
}

// TL4: three sub-agents, two mid-turn and one yielded on a wake, all go on when their parent's
// limit ends, and each is told that no agent above it runs.
#[tokio::test]
async fn a_parents_limit_leaves_three_sub_agents_running_and_each_is_told() {
    use crate::durable_state::agent_lifecycle::{AgentWake, Operation};
    let family = super::child_finished::family("deadline-three-kids", 3, None, true).await;
    let (runtime, room) = (&family.runtime, family.room.clone());
    let store = &runtime.owned.durable_state_store;
    // The second sub-agent ends its turn on a wake that is still armed.
    let parked = &family.kids[1];
    let (task, prompt) = (
        parked.task.task_id.clone(),
        parked.child_prompt.id().to_string(),
    );
    let now = crate::session::unix_epoch_ms();
    let wake: AgentWake = serde_json::from_value(serde_json::json!({
        "id": "parked-wake", "task_id": task, "room_id": room, "agent_id": parked.child,
        "registration_id": "completion-parked-wake", "kind": "timer", "label": "wait for a build",
        "state": "scheduled", "created_at_ms": now, "verified_at_ms": null,
        "next_due_ms": now + 3_600_000, "interval_ms": null, "command": [],
        "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
        "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null, "last_sequence": null,
        "last_delivery": null, "last_delivered_at_ms": null, "last_acknowledged_at_ms": null,
        "alerted_sequence": null
    }))
    .unwrap();
    store
        .agent_lifecycle(Operation::CreateWake {
            task: task.clone(),
            prompt: prompt.clone(),
            wake,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Yield {
            task: task.clone(),
            prompt: prompt.clone(),
            registrations: vec!["completion-parked-wake".into()],
            cursor: 0,
            deadline: Some(now + 3_900_000),
            reason: "wait for the build".into(),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: room.clone(),
            agent: parked.child.clone(),
            prompt: prompt.clone(),
            run: parked.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();
    runtime
        .owned
        .complete_local_prompt_without_advance(&room, &parked.child, Some(&parked.child_run))
        .unwrap();

    let owner = runtime
        .owned
        .session_store
        .get_session(&room)
        .unwrap()
        .owner_user_id()
        .to_string();
    runtime
        .set_agent_deadline(
            &owner,
            crate::local::SetAgentDeadlineRequest {
                session_id: room.clone(),
                agent_id: family.parent.clone(),
                deadline_ms: Some(crate::session::unix_epoch_ms() + 30),
            },
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    for _ in 0..2 {
        runtime
            .tick_agent_deadlines(crate::session::unix_epoch_ms())
            .await
            .unwrap();
    }

    let session = runtime.owned.session_store.get_session(&room).unwrap();
    for (index, kid) in family.kids.iter().enumerate() {
        assert!(
            store.agent_deadline(&room, &kid.child).unwrap().is_none(),
            "kid {index} has no limit"
        );
        if index == 1 {
            assert!(
                !runtime
                    .owned
                    .unsettled_agent_wakes(&room, &kid.child)
                    .unwrap()
                    .is_empty(),
                "the parked sub-agent's wake was not cancelled"
            );
        } else {
            assert!(
                runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &kid.child)
                    .is_some(),
                "kid {index} is still in its turn"
            );
            assert_ne!(
                runtime
                    .owned
                    .provider_store
                    .get_run(&kid.child_run)
                    .unwrap()
                    .state(),
                crate::provider::ProviderRunState::Ended
            );
        }
        let told = store
            .agent_inbox(&room, &kid.child, 0)
            .unwrap()
            .into_iter()
            .find(|event| event.kind == "parent_time_limit_ended")
            .unwrap_or_else(|| panic!("kid {index} was not told"));
        assert!(
            told.payload["message"]
                .as_str()
                .unwrap()
                .contains("You keep running"),
            "{told:?}"
        );
    }
    let text = runtime
        .agent_notices_for_test(&room, &family.parent)
        .into_iter()
        .find(|notice| notice.contains("time limit ended at"))
        .expect("the Room is told");
    for alias in ["child", "child2", "child3"] {
        assert!(text.contains(alias), "{alias} is named: {text}");
    }
}

#[tokio::test]
async fn taxonomy_actual_deadline_transition_is_a_tree_warning_and_pane_status_without_a_card() {
    let team = team_with("taxonomy-deadline-transition", None, true).await;
    let deadline = crate::session::unix_epoch_ms() + 30;
    set_deadline(&team, &team.child, deadline).await;
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    tick_deadline_through_local_cleanup(&team, &team.child_run, crate::session::unix_epoch_ms())
        .await;
    let session = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let response = team
        .runtime
        .list_descendants(
            session.owner_user_id(),
            crate::local::ListDescendantsRequest {
                session_id: team.room.clone(),
                agent_id: team.parent.clone(),
            },
        )
        .unwrap();
    let tree = serde_json::to_value(response).unwrap();
    let node = tree["AgentTree"]["tree"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["agent_id"] == team.child)
        .unwrap();
    assert_eq!(node["state"], "time_limit_ended");
    let status = session
        .active_interactions()
        .iter()
        .find(|interaction| {
            interaction.related_agent_id() == Some(team.child.as_str())
                && interaction.is_pane_status()
        })
        .expect("owning pane warning after the actual transition");
    assert_eq!(
        status.level(),
        crate::session::RuntimeInteractionLevel::Warning
    );
    assert_eq!(status.shown_in_agent_id(), Some(team.child.as_str()));
    assert!(session
        .active_interactions()
        .iter()
        .all(|interaction| interaction.card_type().is_empty()));
    let reached = team
        .runtime
        .owned
        .durable_state_store
        .agent_deadline(&team.room, &team.child)
        .unwrap()
        .unwrap();
    assert_eq!(reached.state, crate::local::AgentDeadlineState::Reached);
    assert!(reached.stopped_at_ms.is_some());
}

// Row 754 + 517: an expired child deadline sends `child_time_limit_ended` to the parent and keeps
// the child's pane status, while every card listing (`room cards <room>`, `room cards`,
// `ListOwnerInteractions`) and outside decision stream reports zero cards.
#[tokio::test]
async fn row754_expired_child_deadline_is_never_listed_in_room_cards_or_outside_events() {
    use crate::durable_state::agent_lifecycle::Operation;
    let team = team_with("deadline-no-room-cards", None, true).await;
    let grant = team.runtime.insert_access_grant_for_test(&team.room);
    let target = crate::local::EventTarget {
        kernel: team.runtime.owned.config_projection.snapshot().daemon_id,
        session_id: team.room.clone(),
        agent_id: None,
    };
    team.runtime
        .subscribe_outside_part(&grant, true, vec![target.clone()])
        .unwrap();

    set_deadline(&team, &team.child, crate::session::unix_epoch_ms() - 1).await;
    for _ in 0..2 {
        tick_deadline_through_local_cleanup(
            &team,
            &team.child_run,
            crate::session::unix_epoch_ms(),
        )
        .await;
    }

    let store = &team.runtime.owned.durable_state_store;
    let ended_events: Vec<_> = store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "child_time_limit_ended")
        .collect();
    assert_eq!(ended_events.len(), 1, "{ended_events:?}");
    let seq = ended_events[0].sequence;
    store
        .agent_lifecycle(Operation::MarkShown {
            room: team.room.clone(),
            agent: team.parent.clone(),
            sequences: vec![seq],
            reader: None,
        })
        .unwrap();
    team.runtime
        .ack_agent_inbox(
            &team.room,
            &team.parent,
            None,
            &serde_json::json!({"sequence": seq, "handled": true}),
            1,
        )
        .await
        .unwrap();

    let session = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let parent_agent = team
        .runtime
        .owned
        .agent_store
        .get_agent(&team.parent)
        .unwrap();
    let owner = session.owner_user_id().to_string();

    // Child pane keeps its PaneStatus warning, never a card.
    let pane_status = session
        .active_interactions()
        .iter()
        .find(|interaction| {
            interaction.related_agent_id() == Some(team.child.as_str())
                && interaction.is_pane_status()
        })
        .expect("child pane retains its deadline pane status");
    assert!(pane_status.card_type().is_empty());
    let status_id = pane_status.id().to_owned();

    // Row 2410: ListOwnerInteractions surfaces the open expired-deadline pane status so an
    // assistant polling it sees what GetSessionState shows; popup card surfaces stay empty.
    let owner_listed = team.runtime.list_owner_interactions(&owner);
    assert_eq!(
        owner_listed
            .iter()
            .map(|card| card.interaction_id.as_str())
            .collect::<Vec<_>>(),
        vec![status_id.as_str()],
        "ListOwnerInteractions must include open expired deadline pane status: {owner_listed:?}"
    );
    assert_eq!(
        owner_listed[0].session_id.as_deref(),
        Some(team.room.as_str())
    );
    assert!(owner_listed[0].person_only.is_none());
    let room_cards = team
        .runtime
        .owner_room_cards(&team.parent, &team.room, None)
        .unwrap();
    assert_eq!(
        room_cards["cards"].as_array().unwrap().len(),
        0,
        "room cards <room> must not list pane status: {room_cards}"
    );
    let kernel_decisions = team
        .runtime
        .owner_kernel_decisions(&session, &parent_agent)
        .unwrap();
    assert_eq!(
        kernel_decisions["cards"].as_array().unwrap().len(),
        0,
        "room cards (kernel decisions) must not list pane status: {kernel_decisions}"
    );
    assert!(
        team.runtime
            .owner_room_card(&team.parent, &status_id, Some(&team.room))
            .is_err(),
        "room card <id> must not expose pane status as a pending card"
    );

    // Neither live outside events nor a late subscriber's open_decisions sees a deadline card.
    let live_interactions: Vec<_> = team
        .runtime
        .outside_store()
        .outside_list(&grant, None, 100)
        .unwrap()
        .unwrap()
        .events
        .into_iter()
        .filter(|event| {
            matches!(
                event.value,
                crate::local::OutsideEventValue::Interaction { .. }
            )
        })
        .collect();
    assert!(
        live_interactions.is_empty(),
        "outside events must not publish pane status as an interaction: {live_interactions:?}"
    );
    let late_grant = team.runtime.insert_access_grant_for_test(&team.room);
    team.runtime
        .subscribe_outside_part(&late_grant, true, vec![target])
        .unwrap();
    let replayed: Vec<_> = team
        .runtime
        .outside_store()
        .outside_list(&late_grant, None, 100)
        .unwrap()
        .unwrap()
        .events
        .into_iter()
        .filter(|event| {
            matches!(
                event.value,
                crate::local::OutsideEventValue::Interaction { .. }
            )
        })
        .collect();
    assert!(
        replayed.is_empty(),
        "open_decisions must not replay pane status as a pending interaction: {replayed:?}"
    );

    // Room list activity, room overview, and pane feed also report zero waiting cards.
    let room_activity =
        crate::runtime::room_list_activity::room_list_session_activity_summary(&session, &owner);
    assert_eq!(
        room_activity.pending_interaction_count, 0,
        "room list activity must not count pane status as a pending card"
    );
    let overview = team
        .runtime
        .dispatch_meta_runtime_tool_call_for_agent(
            &team.room,
            &team.parent,
            crate::transport::runtime_tools::META_SESSION_OVERVIEW_TOOL,
            serde_json::json!({}),
        )
        .await
        .unwrap();
    assert!(
        overview.payload["pending_interactions"]
            .as_array()
            .unwrap()
            .is_empty(),
        "room overview must not list pane status as a pending card: {overview:?}"
    );
    let snapshot = team.runtime.owned.session_snapshot(&team.room).unwrap();
    let child_feed = crate::runtime::pane_feed::project_pane_feed(
        &crate::runtime::pane_feed::PaneFeedSources {
            session: &snapshot,
            activity: &std::collections::BTreeMap::new(),
            processes: &[],
            inbox: &[],
            accounts: &[],
            cloud_origin: None,
        },
        &team.child,
    )
    .unwrap();
    assert!(
        child_feed.cards.is_empty(),
        "pane feed must not list pane status as a waiting card: {child_feed:?}"
    );
    assert_ne!(
        child_feed.state,
        crate::local::PaneState::WaitingForAnswer,
        "pane feed must not enter WaitingForAnswer for a deadline pane status"
    );
}

// Row 754 + 517: a root agent without a parent keeps its pane status warning (and Room notice)
// when its deadline ends, still without appearing as a card in room cards or ListOwnerInteractions.
#[tokio::test]
async fn row754_expired_root_deadline_keeps_pane_status_without_listing_a_card() {
    let team = team_with("deadline-root-pane-status", None, true).await;
    let parent_run = team
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&team.room, &team.parent)
        .expect("running root agent has provider")
        .id()
        .to_string();
    set_deadline(&team, &team.parent, crate::session::unix_epoch_ms() - 1).await;
    for _ in 0..2 {
        tick_deadline_through_local_cleanup(&team, &parent_run, crate::session::unix_epoch_ms())
            .await;
    }

    let session = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let root_agent = team
        .runtime
        .owned
        .agent_store
        .get_agent(&team.parent)
        .unwrap();
    let owner = session.owner_user_id().to_string();

    let status = session
        .active_interactions()
        .iter()
        .find(|interaction| {
            interaction.related_agent_id() == Some(team.parent.as_str())
                && interaction.is_pane_status()
        })
        .expect("root agent keeps its pane status warning");
    assert_eq!(status.shown_in_agent_id(), Some(team.parent.as_str()));
    assert!(status.card_type().is_empty());
    assert!(status.choice("extend_limit").is_some());
    assert!(status.choice("dismiss").is_some());

    let status_id = status.id().to_owned();
    let listed = team.runtime.list_owner_interactions(&owner);
    assert_eq!(
        listed
            .iter()
            .map(|card| card.interaction_id.as_str())
            .collect::<Vec<_>>(),
        vec![status_id.as_str()],
        "Row 2410: ListOwnerInteractions lists the root agent's open expired deadline status"
    );
    assert!(listed[0].person_only.is_none());
    let room_cards = team
        .runtime
        .owner_room_cards(&team.parent, &team.room, None)
        .unwrap();
    assert_eq!(
        room_cards["cards"].as_array().unwrap().len(),
        0,
        "{room_cards}"
    );
    let kernel_decisions = team
        .runtime
        .owner_kernel_decisions(&session, &root_agent)
        .unwrap();
    assert_eq!(
        kernel_decisions["cards"].as_array().unwrap().len(),
        0,
        "{kernel_decisions}"
    );
    let room_activity =
        crate::runtime::room_list_activity::room_list_session_activity_summary(&session, &owner);
    assert_eq!(room_activity.pending_interaction_count, 0);
    let snapshot = team.runtime.owned.session_snapshot(&team.room).unwrap();
    let root_feed = crate::runtime::pane_feed::project_pane_feed(
        &crate::runtime::pane_feed::PaneFeedSources {
            session: &snapshot,
            activity: &std::collections::BTreeMap::new(),
            processes: &[],
            inbox: &[],
            accounts: &[],
            cloud_origin: None,
        },
        &team.parent,
    )
    .unwrap();
    assert!(root_feed.cards.is_empty(), "{root_feed:?}");

    // Extending the deadline closes the root agent's pane status cleanly.
    set_deadline(
        &team,
        &team.parent,
        crate::session::unix_epoch_ms() + 3_600_000,
    )
    .await;
    assert!(
        team.runtime.list_owner_interactions(&owner).is_empty(),
        "extending the limit also clears it from ListOwnerInteractions"
    );
    let session = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    assert!(
        session.active_interactions().is_empty(),
        "extending the limit settles the pane status"
    );
}

// Row 754: when a child's parent has already stopped at its own limit (no living ancestor),
// the child's expiry emits no child_time_limit_ended to the stopped parent, keeps its pane
// status warning, and still lists zero cards on every card surface.
#[tokio::test]
async fn row754_expired_child_with_stopped_parent_keeps_pane_status_without_listing_a_card() {
    let team = team_with("deadline-stopped-parent-pane-status", None, true).await;
    let parent_run = team
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&team.room, &team.parent)
        .expect("running parent has provider")
        .id()
        .to_string();
    set_deadline(&team, &team.parent, crate::session::unix_epoch_ms() - 1).await;
    for _ in 0..2 {
        tick_deadline_through_local_cleanup(&team, &parent_run, crate::session::unix_epoch_ms())
            .await;
    }

    set_deadline(&team, &team.child, crate::session::unix_epoch_ms() - 1).await;
    for _ in 0..2 {
        tick_deadline_through_local_cleanup(
            &team,
            &team.child_run,
            crate::session::unix_epoch_ms(),
        )
        .await;
    }

    let store = &team.runtime.owned.durable_state_store;
    assert!(
        store
            .agent_inbox(&team.room, &team.parent, 0)
            .unwrap()
            .into_iter()
            .all(|event| event.kind != "child_time_limit_ended"),
        "stopped parent is not a living ancestor and must not receive child_time_limit_ended"
    );
    let session = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let parent_agent = team
        .runtime
        .owned
        .agent_store
        .get_agent(&team.parent)
        .unwrap();
    let owner = session.owner_user_id().to_string();
    assert!(
        session.active_interactions().iter().any(|interaction| {
            interaction.related_agent_id() == Some(team.child.as_str())
                && interaction.is_pane_status()
        }),
        "child retains its pane status warning when no living ancestor exists"
    );
    let expected_ids = session
        .active_interactions()
        .iter()
        .filter(|interaction| interaction.is_pane_status())
        .map(|interaction| interaction.id().to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        expected_ids.len(),
        2,
        "parent and child deadline statuses open"
    );
    assert_eq!(
        team.runtime
            .list_owner_interactions(&owner)
            .into_iter()
            .map(|card| card.interaction_id)
            .collect::<std::collections::BTreeSet<_>>(),
        expected_ids,
        "Row 2410: ListOwnerInteractions includes both open expired deadline statuses"
    );
    let room_cards = team
        .runtime
        .owner_room_cards(&team.parent, &team.room, None)
        .unwrap();
    assert_eq!(
        room_cards["cards"].as_array().unwrap().len(),
        0,
        "{room_cards}"
    );
    let kernel_decisions = team
        .runtime
        .owner_kernel_decisions(&session, &parent_agent)
        .unwrap();
    assert_eq!(
        kernel_decisions["cards"].as_array().unwrap().len(),
        0,
        "{kernel_decisions}"
    );
}

#[tokio::test]
async fn tick_agent_deadlines_paces_deadline_clock_beats_and_beats_on_shutdown() {
    let team = team_with("deadline-clock-paced-beats", None, false).await;
    let db_path = team.runtime.owned.durable_state_store.path().to_path_buf();
    let read_clock = || -> Option<u64> {
        let connection = rusqlite::Connection::open(&db_path).unwrap();
        connection
            .query_row(
                "SELECT last_seen_ms FROM agent_deadline_clock WHERE id=1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .ok()
            .map(|value| value as u64)
    };

    // With no armed deadlines, repeated ticks must not write any deadline heartbeat.
    let before_idle_clock = read_clock();
    let now = crate::session::unix_epoch_ms();
    for step in 1..=5 {
        team.runtime
            .tick_agent_deadlines(now + step * 1_000)
            .await
            .unwrap();
    }
    assert_eq!(
        read_clock(),
        before_idle_clock,
        "idle deadline ticks must not write agent_deadline_clock"
    );

    // Arming writes an initial heartbeat; ticks inside the 30 s window must not
    // issue 1 Hz BeatDeadlineClock SQLite writes.
    set_deadline(&team, &team.child, now + 600_000).await;
    let armed_beat = read_clock().expect("arming a deadline writes the initial clock beat");
    for offset in [1_000_u64, 5_000, 15_000, 29_999] {
        team.runtime
            .tick_agent_deadlines(armed_beat + offset)
            .await
            .unwrap();
        assert_eq!(
            read_clock(),
            Some(armed_beat),
            "tick at +{offset} ms must not emit an intermediate BeatDeadlineClock fsync"
        );
    }

    // Crossing the 30 s beat interval records one coarse heartbeat, and
    // subsequent ticks within the next 30 s stay quiet.
    let coarse_beat = armed_beat + 30_000;
    team.runtime
        .tick_agent_deadlines(coarse_beat)
        .await
        .unwrap();
    assert_eq!(read_clock(), Some(coarse_beat));

    team.runtime
        .tick_agent_deadlines(coarse_beat + 10_000)
        .await
        .unwrap();
    assert_eq!(read_clock(), Some(coarse_beat));

    // Graceful shutdown records a final beat so uptime shift has no beat-interval drift.
    let shutdown_floor = crate::session::unix_epoch_ms();
    team.runtime.begin_shutdown().await;
    let shutdown_beat = read_clock().expect("shutdown beat recorded while deadline is armed");
    assert!(
        shutdown_beat >= shutdown_floor.saturating_sub(1_000) && shutdown_beat != coarse_beat,
        "graceful shutdown must persist a fresh beat while a deadline is armed (got {shutdown_beat}, floor {shutdown_floor}, coarse {coarse_beat})"
    );
}

#[tokio::test]
async fn tick_agent_deadlines_paces_durable_deadline_clock_beats_and_exposes_last_seen() {
    let team = team_with("deadline-clock-pace", None, true).await;
    let now = crate::session::unix_epoch_ms();
    set_deadline(&team, &team.parent, now + 60 * 60_000).await;

    let initial = team
        .runtime
        .owned
        .durable_state_store
        .deadline_clock_last_seen_ms()
        .expect("arming a deadline records the durable clock heartbeat");

    team.runtime
        .tick_agent_deadlines(initial + 1_000)
        .await
        .unwrap();
    assert_eq!(
        team.runtime
            .owned
            .durable_state_store
            .deadline_clock_last_seen_ms(),
        Some(initial),
        "ticks within the beat interval must not rewrite and fsync agent_deadline_clock every second"
    );

    team.runtime
        .tick_agent_deadlines(initial + 30_000)
        .await
        .unwrap();
    assert_eq!(
        team.runtime
            .owned
            .durable_state_store
            .deadline_clock_last_seen_ms(),
        Some(initial + 30_000),
        "after the beat interval the durable deadline clock heartbeat must advance"
    );
}

#[tokio::test]
async fn row_2410_list_owner_interactions_surfaces_expired_deadline_and_clears_after_extend() {
    let team = team_with("row-2410-owner-deadline-card", None, true).await;
    let parent_run = team
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&team.room, &team.parent)
        .expect("running root agent has provider")
        .id()
        .to_string();
    set_deadline(&team, &team.parent, crate::session::unix_epoch_ms() - 1).await;
    for _ in 0..2 {
        tick_deadline_through_local_cleanup(&team, &parent_run, crate::session::unix_epoch_ms())
            .await;
    }

    let session = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let owner = session.owner_user_id().to_string();
    let state_card = session
        .active_interactions()
        .iter()
        .find(|item| item.id().starts_with("agent-deadline-ended-") && item.is_pane_status())
        .expect("GetSessionState shows open expired deadline pane status");
    let status_id = state_card.id().to_owned();

    // Non-kernel interaction reusing the deadline prefix must NOT be listed.
    let spoofed = crate::session::RuntimeInteraction::new(
        format!(
            "agent-deadline-ended-spoof-{}",
            crate::session::unix_epoch_ms()
        ),
        &team.parent,
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Warning,
        Some("Spoofed".into()),
        "Spoofed",
        vec![crate::session::RuntimeInteractionChoice::new(
            "dismiss", "Dismiss", "dismiss", None,
        )],
        None,
        None,
        None,
    )
    .without_timeout();
    let _spoof_rx = team
        .runtime
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::PaneStatus,
            &team.room,
            spoofed,
        )
        .await
        .unwrap();

    // Owner sees only the real kernel-owned deadline status; another owner sees nothing.
    let listed = team.runtime.list_owner_interactions(&owner);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].interaction_id, status_id);
    assert_eq!(listed[0].session_id.as_deref(), Some(team.room.as_str()));
    assert!(listed[0].person_only.is_none());
    assert!(listed[0].choices.iter().any(|c| c.id == "extend_limit"));
    assert!(listed[0].choices.iter().any(|c| c.id == "dismiss"));
    assert!(
        team.runtime
            .list_owner_interactions("other-owner")
            .is_empty(),
        "wrong owner must not see another owner's deadline status"
    );

    // Answering via RespondToInteraction(extend_limit) requires the owner and clears it from both views.
    let wrong_owner_err = team
        .runtime
        .owned
        .resolve_runtime_interaction(
            &team.room,
            &status_id,
            "extend_limit",
            None,
            Some("other-owner"),
            false,
        )
        .expect_err("non-owner must not answer the expired deadline status");
    assert!(
        wrong_owner_err
            .to_string()
            .contains("Only the operation owner can answer this decision"),
        "{wrong_owner_err}"
    );
    let outcome = team
        .runtime
        .owned
        .resolve_runtime_interaction(
            &team.room,
            &status_id,
            "extend_limit",
            None,
            Some(&owner),
            false,
        )
        .unwrap();
    assert_eq!(outcome, crate::local::InteractionOutcome::Answered);
    assert!(
        team.runtime.list_owner_interactions(&owner).is_empty(),
        "answering extend_limit clears the deadline status from ListOwnerInteractions"
    );
    let after = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    assert!(
        !after
            .active_interactions()
            .iter()
            .any(|item| item.id() == status_id),
        "answering extend_limit clears the deadline status from GetSessionState"
    );
}

#[tokio::test]
async fn a_limit_in_another_room_tells_the_parent_in_its_own_room_once() {
    check_parent_notice_across_rooms("deadline-apart", false).await;
}

#[tokio::test]
async fn an_old_misplaced_notice_does_not_hide_the_parents_notice() {
    check_parent_notice_across_rooms("deadline-misplaced", true).await;
}

async fn check_parent_notice_across_rooms(label: &str, misplaced: bool) {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation};

    let team = super::child_finished::team_apart(label).await;
    assert_ne!(team.room, team.child_room);
    let store = &team.runtime.owned.durable_state_store;
    let at = crate::session::unix_epoch_ms() - 1;
    let source = format!("deadline:{}", team.child);
    let id = format!("{at}:ended");
    store
        .agent_lifecycle(Operation::SetDeadline {
            room: team.child_room.clone(),
            agent: team.child.clone(),
            deadline: Some(at),
        })
        .unwrap();
    if misplaced {
        store
            .agent_lifecycle(Operation::Occur(occurrence(
                &team.child_room,
                &team.parent,
                &source,
                &id,
                "child_time_limit_ended",
                serde_json::json!({"child_agent_id": team.child, "deadline_ms": at}),
            )))
            .unwrap();
    }
    let notices = |room: &str| {
        store
            .agent_inbox_occurrence(room, &team.parent, &id)
            .unwrap()
    };
    let before = notices(&team.child_room);
    for _ in 0..2 {
        team.runtime
            .tell_parent_limit_ended(&team.child_room, &team.child)
            .await;
    }
    let received = notices(&team.room);
    let wrong = notices(&team.child_room);
    assert_eq!(
        (received.len(), wrong.len()),
        (1, usize::from(misplaced)),
        "notices in the parent's Room and the helper's Room"
    );
    assert_eq!(received[0].kind, "child_time_limit_ended");
    assert_eq!(received[0].source_id, source);
    assert_eq!(received[0].payload["child_agent_id"], team.child);
    assert!(received[0].urgent);
    if misplaced {
        assert_eq!(wrong[0].sequence, before[0].sequence);
        assert_eq!(wrong[0].payload, before[0].payload);
    }
}
