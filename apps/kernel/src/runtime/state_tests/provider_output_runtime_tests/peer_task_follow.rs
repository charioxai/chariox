// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A coordinator follows one task of a lane agent in another room of the same owner through the
//! subscribe tool, and hears of its end as a peer event.
use super::*;
use crate::durable_state::agent_lifecycle::{Operation, Outcome};

struct Turn {
    room: String,
    agent: String,
    prompt: crate::session::PromptQueueItem,
    run: String,
}

/// One running turn of the root agent of each of two rooms of one owner.
async fn two_rooms(
    label: &str,
) -> (
    KernelRuntimeState,
    [Turn; 2],
    [crate::test_support::TestWorktree; 2],
) {
    let worktrees = [
        crate::test_support::TestWorktree::new(&format!("{label}-coordinator")),
        crate::test_support::TestWorktree::new(&format!("{label}-lane")),
    ];
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let mut turns = Vec::new();
    for worktree in &worktrees {
        let (room, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                room.id(),
                "client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    room.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .unwrap();
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .submit_prompt(
                room.id(),
                attachment.id(),
                Some(agent.id()),
                "work",
                Vec::new(),
            )
            .unwrap()
        else {
            panic!("the turn starts")
        };
        turns.push(Turn {
            room: room.id().into(),
            agent: agent.id().into(),
            prompt,
            run: run.id().into(),
        });
    }
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    for turn in &turns {
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: turn.room.clone(),
                agent: turn.agent.clone(),
                prompt: turn.prompt.id().into(),
                run: Some(turn.run.clone()),
                now: 1,
            })
            .unwrap();
    }
    let [coordinator, lane] = <[Turn; 2]>::try_from(turns).ok().unwrap();
    (runtime, [coordinator, lane], worktrees)
}

#[tokio::test]
async fn a_coordinator_follows_a_lane_task_in_another_room_until_it_ends() {
    let (runtime, [coordinator, lane], _worktrees) = two_rooms("peer-task-follow").await;
    let token = runtime
        .owned
        .provider_store
        .get_run(&coordinator.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    let followed = runtime
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.events.subscribe",
            serde_json::json!({
                "work_id": coordinator.prompt.id(),
                "origin_prompt_id": coordinator.prompt.id(),
                "source_id": lane.prompt.id(),
                "room": lane.room,
            }),
        )
        .await
        .expect("a lane task in another room of the owner can be followed")
        .payload;
    assert_eq!(followed["source_id"], lane.prompt.id(), "{followed}");
    assert_eq!(followed["agent_id"], lane.agent.as_str(), "{followed}");
    let registration = followed["registration_id"].as_str().unwrap();

    let store = &runtime.owned.durable_state_store;
    let Outcome::Settled { task, correction } = store
        .agent_lifecycle(Operation::Settle {
            room: lane.room.clone(),
            agent: lane.agent.clone(),
            prompt: lane.prompt.id().into(),
            run: lane.run.clone(),
            has_answer: true,
            cancelled: false,
            now: 2,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    runtime
        .owned
        .complete_local_prompt_without_advance(&lane.room, &lane.agent, Some(&lane.run))
        .unwrap();
    runtime
        .finish_agent_task_settlement(Some((task, correction)), &lane.prompt)
        .await
        .unwrap();

    let events: Vec<_> = store
        .agent_inbox(&coordinator.room, &coordinator.agent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "peer_event")
        .collect();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["event"], "turn_ended", "{events:?}");
    assert_eq!(events[0].payload["turn"]["turn_ref"], lane.prompt.id());
    assert!(events[0].payload.get("public_answer").is_none());
    assert!(
        !store
            .agent_registration(registration)
            .unwrap()
            .unwrap()
            .live,
        "the follow ends with the task it follows"
    );
}

#[tokio::test]
async fn a_followed_turn_ends_while_another_task_is_open() {
    let (runtime, [coordinator, lane], _worktrees) = two_rooms("peer-other-task").await;
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: lane.room.clone(),
            agent: lane.agent.clone(),
            prompt: "other-task".into(),
            run: Some(lane.run.clone()),
            now: 2,
        })
        .unwrap();
    assert!(store
        .agent_has_other_unfinished_task(&lane.room, &lane.agent, lane.prompt.id())
        .unwrap());

    finish_followed_turn(&runtime, &coordinator, &lane).await;
}

#[tokio::test]
async fn a_followed_turn_ends_before_its_background_timer() {
    let (runtime, [coordinator, lane], _worktrees) = two_rooms("peer-timer").await;
    let run = runtime.owned.provider_store.get_run(&lane.run).unwrap();
    runtime
        .dispatch_authenticated_runtime_tool_call(
            run.runtime_mcp_auth_token().unwrap(),
            "chariox.events.timer",
            serde_json::json!({
                "work_id":lane.prompt.id(), "origin_prompt_id":lane.prompt.id(),
                "label":"background", "delay_ms":60_000
            }),
        )
        .await
        .unwrap();
    finish_followed_turn(&runtime, &coordinator, &lane).await;
    let task = runtime
        .owned
        .durable_state_store
        .agent_task(lane.prompt.id())
        .unwrap()
        .unwrap();
    assert!(runtime.owned.agent_task_resources_unsettled(&task).unwrap());
}

impl Turn {
    fn tool_token(&self, runtime: &KernelRuntimeState) -> String {
        runtime
            .owned
            .provider_store
            .get_run(&self.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned()
    }
}

async fn follow_agent(runtime: &KernelRuntimeState, coordinator: &Turn, lane: &Turn) -> String {
    let token = coordinator.tool_token(runtime);
    let followed = runtime
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.events.subscribe",
            serde_json::json!({
                "work_id": coordinator.prompt.id(),
                "origin_prompt_id": coordinator.prompt.id(),
                "source_id": lane.agent,
                "room": lane.room,
            }),
        )
        .await
        .expect("a lane agent in another room of the owner can be followed")
        .payload;
    followed["registration_id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn following_an_agent_in_another_room_after_provider_failure_reports_it_once() {
    let (runtime, [coordinator, lane], _worktrees) = two_rooms("late-peer-failure").await;
    runtime
        .owned
        .complete_local_prompt_without_advance(&lane.room, &lane.agent, Some(&lane.run))
        .unwrap();
    let settlement = runtime
        .owned
        .settle_agent_task(&lane.room, &lane.agent, &lane.prompt, &lane.run, true)
        .unwrap();
    let failure = crate::provider::TurnOutcome::provider_failure(
        crate::provider::TurnOutcomeKind::ProviderCrashed,
        false,
    );
    runtime
        .finish_failed_agent_task_settlement(settlement, &lane.prompt, Some(&failure))
        .await
        .unwrap();

    let id = follow_agent(&runtime, &coordinator, &lane).await;
    follow_agent(&runtime, &coordinator, &lane).await;
    let store = &runtime.owned.durable_state_store;
    let events = store
        .agent_inbox(&coordinator.room, &coordinator.agent, 0)
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].kind, "peer_event");
    assert_eq!(events[0].payload["event"], "turn_failed");
    assert_eq!(
        events[0].occurrence_id,
        format!("task-terminal-{}", lane.prompt.id())
    );
    assert!(store.agent_registration(&id).unwrap().unwrap().live);

    runtime
        .dispatch_authenticated_runtime_tool_call(
            &coordinator.tool_token(&runtime),
            "chariox.events.yield",
            serde_json::json!({
                "work_id": coordinator.prompt.id(), "origin_prompt_id": coordinator.prompt.id(),
                "registration_ids": [id], "inbox_cursor": 0, "reason": "the helper's result",
            }),
        )
        .await
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: coordinator.room.clone(),
            agent: coordinator.agent.clone(),
            prompt: coordinator.prompt.id().into(),
            run: coordinator.run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    runtime
        .owned
        .complete_local_prompt_without_advance(
            &coordinator.room,
            &coordinator.agent,
            Some(&coordinator.run),
        )
        .unwrap();
    runtime
        .deliver_agent_inbox(&coordinator.room, &coordinator.agent)
        .await
        .unwrap();
    let session = runtime
        .owned
        .session_store
        .get_session(&coordinator.room)
        .unwrap();
    let wake = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &coordinator.agent)
        .expect("the result wakes the waiting agent");
    let batch = store
        .agent_events_for_prompt(&coordinator.room, &coordinator.agent, wake.id())
        .unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].sequence, events[0].sequence);
}

async fn finish_followed_turn(runtime: &KernelRuntimeState, coordinator: &Turn, lane: &Turn) {
    let store = &runtime.owned.durable_state_store;
    let registration = follow_agent(runtime, coordinator, lane).await;

    let Outcome::Settled { task, correction } = store
        .agent_lifecycle(Operation::Settle {
            room: lane.room.clone(),
            agent: lane.agent.clone(),
            prompt: lane.prompt.id().into(),
            run: lane.run.clone(),
            has_answer: true,
            cancelled: false,
            now: 3,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    runtime
        .owned
        .complete_local_prompt_without_advance(&lane.room, &lane.agent, Some(&lane.run))
        .unwrap();
    runtime
        .finish_agent_task_settlement(Some((task, correction)), &lane.prompt)
        .await
        .unwrap();

    let events: Vec<_> = store
        .agent_inbox(&coordinator.room, &coordinator.agent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "peer_event")
        .collect();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["event"], "turn_ended", "{events:?}");
    assert!(
        store
            .agent_registration(&registration)
            .unwrap()
            .unwrap()
            .live,
        "an agent follow stays live after reporting a turn end"
    );
}

#[tokio::test]
async fn a_peer_agent_follow_hears_turn_ended_when_agent_has_another_unfinished_task() {
    let (runtime, [coordinator, lane], _worktrees) =
        two_rooms("peer-follow-other-unfinished").await;
    let token = runtime
        .owned
        .provider_store
        .get_run(&coordinator.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    let followed = runtime
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.events.subscribe",
            serde_json::json!({
                "work_id": coordinator.prompt.id(),
                "origin_prompt_id": coordinator.prompt.id(),
                "source_id": lane.agent,
                "room": lane.room,
            }),
        )
        .await
        .expect("a lane agent in another room of the owner can be followed")
        .payload;
    let registration = followed["registration_id"].as_str().unwrap();

    // Give the followed agent a second unfinished (waiting) task before its
    // current turn settles, mirroring an agent with an earlier parked wait.
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: lane.room.clone(),
            agent: lane.agent.clone(),
            prompt: "parked-earlier-wait".into(),
            run: Some(lane.run.clone()),
            now: 2,
        })
        .unwrap();
    assert!(store
        .agent_has_other_unfinished_task(&lane.room, &lane.agent, lane.prompt.id())
        .unwrap());

    let Outcome::Settled { task, correction } = store
        .agent_lifecycle(Operation::Settle {
            room: lane.room.clone(),
            agent: lane.agent.clone(),
            prompt: lane.prompt.id().into(),
            run: lane.run.clone(),
            has_answer: true,
            cancelled: false,
            now: 3,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    runtime
        .owned
        .complete_local_prompt_without_advance(&lane.room, &lane.agent, Some(&lane.run))
        .unwrap();
    runtime
        .finish_agent_task_settlement(Some((task, correction)), &lane.prompt)
        .await
        .unwrap();

    let events: Vec<_> = store
        .agent_inbox(&coordinator.room, &coordinator.agent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "peer_event")
        .collect();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["event"], "turn_ended", "{events:?}");
    assert!(
        store
            .agent_registration(registration)
            .unwrap()
            .unwrap()
            .live,
        "an agent follow stays live after reporting a turn end"
    );
}

#[tokio::test]
async fn a_peer_agent_follow_hears_turn_failed_once_when_cancelled_with_unsettled_resources() {
    let (runtime, [coordinator, lane], _worktrees) =
        two_rooms("peer-follow-cancelled-unsettled").await;
    let token = runtime
        .owned
        .provider_store
        .get_run(&coordinator.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    runtime
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.events.subscribe",
            serde_json::json!({
                "work_id": coordinator.prompt.id(),
                "origin_prompt_id": coordinator.prompt.id(),
                "source_id": lane.agent,
                "room": lane.room,
            }),
        )
        .await
        .expect("follow lane agent");

    // Arm an unsettled timer obligation on the lane's task so cancelling it leaves
    // resources_unsettled == true (publishes_own == false, turn_ended == true).
    let lane_token = runtime
        .owned
        .provider_store
        .get_run(&lane.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    let timer = runtime
        .dispatch_authenticated_runtime_tool_call(
            &lane_token,
            "chariox.events.timer",
            serde_json::json!({
                "work_id": lane.prompt.id(),
                "origin_prompt_id": lane.prompt.id(),
                "label": "pending-cancel-timer",
                "delay_ms": 60_000,
            }),
        )
        .await
        .expect("arm timer")
        .payload;
    let wake_id = timer["wake_id"].as_str().unwrap().to_owned();

    let store = &runtime.owned.durable_state_store;
    let Outcome::Settled { task, correction } = store
        .agent_lifecycle(Operation::Settle {
            room: lane.room.clone(),
            agent: lane.agent.clone(),
            prompt: lane.prompt.id().into(),
            run: lane.run.clone(),
            has_answer: false,
            cancelled: true,
            now: 3,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    runtime
        .owned
        .complete_local_prompt_without_advance(&lane.room, &lane.agent, Some(&lane.run))
        .unwrap();
    runtime
        .finish_agent_task_settlement(Some((task.clone(), correction)), &lane.prompt)
        .await
        .unwrap();

    let events: Vec<_> = store
        .agent_inbox(&coordinator.room, &coordinator.agent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "peer_event")
        .collect();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["event"], "turn_failed", "{events:?}");
    assert_eq!(
        events[0].occurrence_id,
        format!("task-terminal-{}", task.task_id)
    );

    // Settling the timer later triggers publish_agent_task_completion with a populated answer
    // under the same task-terminal-<task_id> occurrence; promotion must succeed without
    // occurrence conflict and peer followers must NOT get a duplicate event.
    store
        .agent_lifecycle(Operation::SourceOutcome {
            room: lane.room.clone(),
            source: wake_id,
            occurrence: "cancelled".into(),
            success: false,
            public_answer: None,
            now: 4,
        })
        .unwrap();
    let answer = serde_json::json!({
        "agent_id": lane.agent,
        "task_id": task.task_id,
        "prompt_id": task.prompt_id,
        "outcome": "cancelled",
    });
    runtime
        .publish_agent_task_completion(&task, None, Some(answer))
        .await
        .expect("promoting a peer_only occurrence with a populated answer must publish cleanly");
    let events_after: Vec<_> = store
        .agent_inbox(&coordinator.room, &coordinator.agent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "peer_event")
        .collect();
    assert_eq!(events_after.len(), 1, "{events_after:?}");
}
