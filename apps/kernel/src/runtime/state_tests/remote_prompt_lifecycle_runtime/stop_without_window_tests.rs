// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1915: pausing a goal and ending a meta agent's task stop the turns of agents on another
//! machine although the window that sent those turns is gone. No worker answers here.
use super::*;
use crate::durable_state::agent_lifecycle::{
    completion, CancelInitiator, ExecutionState, Operation,
};
use crate::session::{PromptQueueItem, PromptStatus};

const TURN_ENDS_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

struct Room {
    runtime: KernelRuntimeState,
    session_id: String,
    owner: String,
    lead: String,
    led: Vec<String>,
}

fn turn_of(agent_id: &str) -> String {
    format!("turn-{agent_id}")
}

fn waiting_of(agent_id: &str) -> String {
    format!("waiting-{agent_id}")
}

impl Room {
    /// A lead and the agents it leads. Each of those works on another machine and has a message
    /// waiting behind its turn. The window that sent all of them is gone.
    async fn with_led_agents(count: usize) -> Self {
        Self::with_led_agents_on(count, crate::config::DaemonConfig::for_tests(), WORKER_ID).await
    }

    async fn with_led_agents_on(
        count: usize,
        mut config: crate::config::DaemonConfig,
        worker_id: &str,
    ) -> Self {
        // As in the program: a turn keeps the id of its message.
        config.room_agent_tools = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).expect("daemon should boot");
        let (session, lead) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "stop-without-window",
                std::env::current_dir()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            ))
            .expect("session should be created");
        let window = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "window-that-closes",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("the window should attach");
        let mut led = Vec::new();
        for number in 0..count {
            let agent = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(crate::agent::CreateAgentRequest::new(
                    session.id(),
                    "dev-stub",
                ))
                .expect("the led agent should spawn");
            // An agent starts others only from a running turn, and the lead has none here.
            app.agents
                .set_parent_agent(agent.id(), Some(crate::agent::AgentRef::local(lead.id())))
                .expect("the agent should get its lead");
            let run = format!("{WORKER_RUN_ID}-{number}");
            app.agents
                .bind_remote_execution(
                    agent.id(),
                    crate::agent::RemoteAgentBinding {
                        worker_kernel_id: worker_id.to_string(),
                        worker_machine_id: "worker-machine-without-window".to_string(),
                        execution_lease_id: format!("worker-lease-{number}"),
                        leased_agent_id: format!("{LEASED_AGENT_ID}-{number}"),
                        active_worker_provider_run_id: Some(run.clone()),
                        relay_url: None,
                        relay_token: None,
                        relay_peer_protocol_version: Some(
                            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                        ),
                        worker_worktree_id: None,
                    },
                )
                .expect("the agent should bind to its worker");
            for prompt_id in [turn_of(agent.id()), waiting_of(agent.id())] {
                app.prompt_owner_submit_prepared_prompt(
                    session.id(),
                    PromptQueueItem::new(
                        &prompt_id,
                        window.id(),
                        agent.id(),
                        "work on the other machine",
                        PromptStatus::Queued,
                    )
                    // A waiting message keeps its id only as a request that can be told again.
                    .with_durable_operation(format!("send-{prompt_id}"), "made-up message"),
                    false,
                )
                .expect("the message should be taken");
            }
            let taken = app
                .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
                .unwrap()
                .expect("the first message should run");
            assert_eq!(taken.id(), turn_of(agent.id()));
            app.mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                &turn_of(agent.id()),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(run),
                None,
            )
            .expect("the turn should run on the worker");
            led.push(agent.id().to_string());
        }
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        runtime
            .detach_attachment(window.id())
            .expect("the window should close");
        Self {
            runtime,
            session_id: session.id().to_string(),
            owner: session.owner_user_id().to_string(),
            lead: lead.id().to_string(),
            led,
        }
    }

    fn prompts(&self, agent_id: &str) -> (Option<PromptQueueItem>, Vec<String>) {
        let session = self
            .runtime
            .owned
            .session_store
            .get_session(&self.session_id)
            .unwrap();
        let (active, queued) = self
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, agent_id);
        let queued = queued.iter().map(|prompt| prompt.id().to_string());
        (active, queued.collect())
    }

    async fn turn_ends(&self, agent_id: &str) {
        let started = std::time::Instant::now();
        while self
            .prompts(agent_id)
            .0
            .is_some_and(|prompt| prompt.id() == turn_of(agent_id))
        {
            assert!(
                started.elapsed() < TURN_ENDS_WITHIN,
                "the turn of {agent_id} goes on"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// The led agents in the order in which the lead stops them.
    fn led_in_order(&self) -> Vec<String> {
        self.runtime
            .owned
            .agent_store
            .get_session_agents(&self.session_id)
            .into_iter()
            .map(|agent| agent.id().to_string())
            .filter(|agent| self.led.contains(agent))
            .collect()
    }

    async fn nothing_is_left(&self, agent_id: &str) {
        let started = std::time::Instant::now();
        loop {
            let (active, queued) = self.prompts(agent_id);
            if active.is_none() && queued.is_empty() {
                return;
            }
            assert!(
                started.elapsed() < TURN_ENDS_WITHIN,
                "{agent_id} goes on: {active:?} {queued:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    fn start_goal(&self, agent_id: &str, now: u64) {
        for operation in [
            Operation::Begin {
                owner: self.owner.clone(),
                room: self.session_id.clone(),
                agent: agent_id.to_string(),
                prompt: turn_of(agent_id),
                run: Some("goal-run".into()),
                now,
            },
            Operation::StartGoal {
                task: turn_of(agent_id),
                owner: self.owner.clone(),
                objective: "Review the repository".into(),
                minutes: 10,
                now,
            },
        ] {
            self.runtime
                .owned
                .durable_state_store
                .agent_lifecycle(operation)
                .expect("the goal should start");
        }
    }

    fn goal_task(&self) -> crate::durable_state::agent_lifecycle::AgentTaskExecution {
        self.runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&self.session_id), Some(&self.led[0]))
            .unwrap()
            .into_iter()
            .find(|task| task.goal.is_some())
            .expect("the goal's task")
    }

    async fn pause_goal(
        &self,
    ) -> Result<crate::durable_state::agent_lifecycle::AgentTaskExecution, crate::error::DaemonError>
    {
        let task = self.goal_task();
        self.runtime
            .control_goal_for_owner(super::super::super::agent_goal_runtime::GoalControlInput {
                session_id: &self.session_id,
                owner: &self.owner,
                target_agent_id: Some(&self.led[0]),
                goal_id: &task.goal.as_ref().unwrap().id,
                revision: task.revision,
                action: "pause",
                value: None,
                sudo: None,
            })
            .await
    }

    async fn end_lead_task(&self) -> Result<(), crate::error::DaemonError> {
        self.runtime
            .owned
            .agent_store
            .activate_agent_meta_mode(&self.lead, None)
            .expect("the lead should enter meta mode");
        self.runtime
            .mutate_metaagent_task_session(&self.session_id, "metaagent_task_updated", |sessions| {
                sessions.start_or_update_metaagent_task(
                    &self.session_id,
                    &self.lead,
                    "lead the others",
                )?;
                sessions.get_session(&self.session_id)
            })
            .expect("the lead's task should start");
        self.runtime
            .execute_metaagent_task_request(
                &self.owner,
                crate::local::LocalDaemonRequest::AbortMetaagentTask(
                    crate::local::AbortMetaagentTaskRequest {
                        session_id: self.session_id.clone(),
                        metaagent_id: self.lead.clone(),
                        reason: None,
                    },
                ),
            )
            .await
            .map(drop)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pausing_a_goal_stops_its_turn_whose_window_is_gone() {
    let room = Room::with_led_agents(1).await;
    let agent = room.led[0].clone();
    room.start_goal(&agent, crate::session::unix_epoch_ms());

    room.pause_goal()
        .await
        .expect("the pause should be taken without an error");

    room.turn_ends(&agent).await;
    assert_eq!(
        room.prompts(&agent).0.map(|prompt| prompt.id().to_string()),
        Some(waiting_of(&agent)),
        "the person's own waiting message goes on"
    );
}

/// The goal's own turn is over: the person's other message runs, and the goal's check waits behind
/// it. Gives the check and the running message.
fn check_waits_behind_another_message(room: &Room, now: u64) -> (String, String) {
    let agent = &room.led[0];
    let window = room
        .prompts(agent)
        .0
        .unwrap()
        .source_attachment_id()
        .to_string();
    room.start_goal(agent, now);
    let owned = &room.runtime.owned;
    owned
        .durable_state_store
        .agent_lifecycle(Operation::Settle {
            room: room.session_id.clone(),
            agent: agent.clone(),
            prompt: turn_of(agent),
            run: "goal-run".into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .expect("the goal's work should end");
    let check = completion::evaluation(&room.goal_task())
        .expect("the goal is checked next")
        .prompt_id
        .clone();
    let session = owned.session_store.get_session(&room.session_id).unwrap();
    owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, agent)
        .expect("the goal's turn should end");
    let running = owned
        .prompt_state_owner
        .activate_next_queued_prompt_for_dispatch(&session, agent, None)
        .expect("the queue should be readable")
        .expect("the other message should run");
    owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &session,
            PromptQueueItem::new(
                &check,
                &window,
                agent,
                "Check completion",
                PromptStatus::Queued,
            )
            .with_durable_operation(&check, format!("task:{}:1", turn_of(agent)))
            .with_prompt_origin(crate::session::PromptOrigin::CompletionCheck),
            true,
            true,
        )
        .expect("the check should wait");
    owned
        .mirror_prompt_owner_agent_state(&room.session_id, agent)
        .unwrap();
    assert_eq!(room.prompts(agent).1, std::slice::from_ref(&check));
    (check, running.id().to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pausing_a_goal_takes_back_its_waiting_check_whose_window_is_gone() {
    let room = Room::with_led_agents(1).await;
    let agent = room.led[0].clone();
    let (_, running) = check_waits_behind_another_message(&room, crate::session::unix_epoch_ms());

    room.pause_goal()
        .await
        .expect("the pause should be taken without an error");

    let (active, queued) = room.prompts(&agent);
    assert!(queued.is_empty(), "the check still waits: {queued:?}");
    let active = active.expect("the other message goes on");
    assert_eq!(active.id(), running);
    assert_ne!(active.status(), PromptStatus::Cancelling);
    assert_ne!(room.goal_task().state, ExecutionState::Working);
}

/// The worker restarted while the goal's check waited, and the time of the check ran out: it is
/// asked once more, and the old one leaves the queue although its window is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_check_whose_time_ran_out_leaves_the_queue_although_its_window_is_gone() {
    let room = Room::with_led_agents(1).await;
    let agent = room.led[0].clone();
    let started = crate::session::unix_epoch_ms() - 3_600_000;
    let (check, running) = check_waits_behind_another_message(&room, started);
    let owned = &room.runtime.owned;
    let task = room.goal_task();
    owned
        .durable_state_store
        .agent_lifecycle(Operation::BindGoalCheckLease {
            task: task.task_id.clone(),
            prompt: check.clone(),
            lease: room.runtime.check_lease(&agent).unwrap(),
        })
        .expect("the check should be bound to its worker");
    let mut binding = owned
        .agent_store
        .get_agent(&agent)
        .unwrap()
        .remote_execution()
        .cloned()
        .unwrap();
    binding.execution_lease_id = "worker-lease-after-restart".into();
    owned
        .agent_store
        .bind_remote_execution(&agent, binding)
        .unwrap();

    let expiry = room
        .runtime
        .expire_goal_check(&room.goal_task(), &check, crate::session::unix_epoch_ms())
        .await
        .expect("the end of the check's time should be taken without an error");

    assert!(matches!(
        expiry,
        super::super::super::agent_goal_runtime::CheckExpiry::Retried
    ));
    let (active, queued) = room.prompts(&agent);
    assert!(
        !queued.contains(&check),
        "the old check still waits: {queued:?}"
    );
    let active = active.expect("the other message goes on");
    assert_eq!(active.id(), running);
    assert_ne!(active.status(), PromptStatus::Cancelling);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ending_a_leads_task_stops_every_led_agent_whose_window_is_gone() {
    let room = Room::with_led_agents(3).await;

    room.end_lead_task()
        .await
        .expect("the end should be taken without an error");

    for agent in &room.led {
        room.turn_ends(agent).await;
        let (active, queued) = room.prompts(agent);
        assert!(active.is_none(), "a waiting message started: {active:?}");
        assert!(queued.is_empty(), "{queued:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_led_agent_whose_stop_fails_keeps_its_messages_and_the_others_are_stopped() {
    let room = Room::with_led_agents(3).await;
    // The first one the lead comes to: every change of its messages fails to be stored.
    let failing = room.led_in_order().remove(0);
    let database = rusqlite::Connection::open(room.runtime.owned.durable_state_store.path())
        .expect("durable store should open");
    database
        .execute_batch(&format!(
            "CREATE TRIGGER fail_the_stop BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = '{kind}'
               AND json_extract(NEW.payload_json, '$.agent_id') = '{failing}'
             BEGIN SELECT RAISE(FAIL, 'injected stop failure'); END;",
            kind = crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND,
        ))
        .expect("fault trigger should install");

    room.end_lead_task()
        .await
        .expect_err("the person hears that one agent was not stopped");

    assert_eq!(
        room.prompts(&failing).1,
        [waiting_of(&failing)],
        "no message is dropped before the stop has worked"
    );
    assert_ne!(
        room.prompts(&failing).0.map(|turn| turn.status()),
        Some(PromptStatus::Cancelling),
        "a stop that was not stored does not count as one"
    );
    for agent in room.led.iter().filter(|agent| **agent != failing) {
        room.turn_ends(agent).await;
        let (active, queued) = room.prompts(agent);
        assert!(active.is_none(), "a waiting message started: {active:?}");
        assert!(queued.is_empty(), "{queued:?}");
    }

    // The person tries again: now it is stopped as well.
    database
        .execute_batch("DROP TRIGGER fail_the_stop;")
        .expect("fault trigger should go");
    room.end_lead_task()
        .await
        .expect("the second try should be taken");
    room.nothing_is_left(&failing).await;
}

/// An agent's stop could not be stored, so the turn goes on. The person's stop after it is the
/// person's, not the agent's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_stop_after_an_agents_stop_that_was_not_stored_is_the_persons() {
    let room = Room::with_led_agents(1).await;
    let agent = room.led[0].clone();
    let owned = &room.runtime.owned;
    room.start_goal(&agent, crate::session::unix_epoch_ms());
    let lead = owned.agent_store.get_agent(&room.lead).unwrap();
    let lead_seat = room
        .runtime
        .ensure_agent_message_attachment(&room.session_id, &lead)
        .expect("the lead should get its seat");
    let stop_from = |seat: &str| {
        owned.begin_remote_prompt_cancellation_if_matches(
            &room.session_id,
            &agent,
            seat,
            Some(&turn_of(&agent)),
        )
    };
    let database = rusqlite::Connection::open(owned.durable_state_store.path())
        .expect("durable store should open");
    database
        .execute_batch(&format!(
            "CREATE TRIGGER fail_the_stop BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = '{kind}'
             BEGIN SELECT RAISE(FAIL, 'injected stop failure'); END;",
            kind = crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND,
        ))
        .expect("fault trigger should install");
    stop_from(&lead_seat)
        .map(drop)
        .expect_err("the agent hears that its stop was not stored");
    database
        .execute_batch("DROP TRIGGER fail_the_stop;")
        .expect("fault trigger should go");
    let turn = room.prompts(&agent).0.expect("the turn goes on");
    assert_ne!(turn.status(), PromptStatus::Cancelling);

    stop_from(turn.source_attachment_id())
        .expect("the person's stop should be taken")
        .expect("the turn should be stopped");

    assert!(
        room.goal_task().recorded_cancel_initiator() == CancelInitiator::Owner,
        "the turn counts as stopped by the agent"
    );

    // An agent's stop that was stored is still the agent's.
    let room = Room::with_led_agents(1).await;
    let agent = room.led[0].clone();
    let owned = &room.runtime.owned;
    room.start_goal(&agent, crate::session::unix_epoch_ms());
    let lead = owned.agent_store.get_agent(&room.lead).unwrap();
    let lead_seat = room
        .runtime
        .ensure_agent_message_attachment(&room.session_id, &lead)
        .expect("the lead should get its seat");
    owned
        .begin_remote_prompt_cancellation_if_matches(
            &room.session_id,
            &agent,
            &lead_seat,
            Some(&turn_of(&agent)),
        )
        .expect("the agent's stop should be taken")
        .expect("the turn should be stopped");
    assert!(
        room.goal_task().recorded_cancel_initiator() == CancelInitiator::Agent,
        "the turn does not count as stopped by the agent"
    );
}

/// The lead's stop still waits for the worker of its first agent. Meanwhile the last agent's turn
/// ends, the agent moves (home, or from home to a worker) and its waiting message starts there.
async fn an_agent_moves_during_the_stop(home: bool) {
    use crate::runtime::state::kernel_access::test_support::worker_spy::WorkerSpy;
    let worker = WorkerSpy::new(true);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.relay_url = Some(worker.url.clone());
    config.relay_token = Some("moved-agent-fixture".into());
    let room = Room::with_led_agents_on(2, config, &worker.id).await;
    let owned = &room.runtime.owned;
    let moved = room.led_in_order().remove(1);
    let on_worker = owned
        .agent_store
        .get_agent(&moved)
        .unwrap()
        .remote_execution()
        .cloned()
        .unwrap();
    if !home {
        owned.agent_store.clear_remote_execution(&moved).unwrap();
    }
    let end = room.end_lead_task();
    let moves = async {
        worker.discovery_started.notified().await;
        let session = owned.session_store.get_session(&room.session_id).unwrap();
        owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &moved)
            .expect("its turn should end by itself");
        if home {
            owned.agent_store.clear_remote_execution(&moved).unwrap();
        } else {
            owned
                .agent_store
                .bind_remote_execution(&moved, on_worker)
                .unwrap();
        }
        let started = owned
            .prompt_state_owner
            .activate_next_queued_prompt_for_dispatch(&session, &moved, None)
            .unwrap()
            .expect("its waiting message should start");
        assert_eq!(started.id(), waiting_of(&moved));
    };
    let (ended, ()) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(end, moves)
    })
    .await
    .expect("the lead's end should be answered");
    ended.expect("the end should be taken without an error");

    for agent in &room.led {
        room.nothing_is_left(agent).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_led_agent_that_moves_home_during_the_stop_is_stopped_there() {
    an_agent_moves_during_the_stop(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_led_agent_that_moves_to_a_worker_during_the_stop_is_stopped_there() {
    an_agent_moves_during_the_stop(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn editing_a_running_goal_stops_its_turn_and_starts_the_updated_objective() {
    let room = Room::with_led_agents(1).await;
    let agent = room.led[0].clone();
    room.start_goal(&agent, crate::session::unix_epoch_ms());
    // Clear the unrelated queued message so only the goal's own continuation follows the stopped turn.
    let session = room
        .runtime
        .owned
        .session_store
        .get_session(&room.session_id)
        .unwrap();
    let (_, queued_items) = room
        .runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent);
    room.runtime
        .owned
        .cancel_queued_prompt_of_any_window(
            &room.session_id,
            &agent,
            queued_items[0].source_attachment_id(),
            &waiting_of(&agent),
        )
        .unwrap();

    let before = room.goal_task();
    let edited = room
        .runtime
        .control_goal_for_owner(super::super::super::agent_goal_runtime::GoalControlInput {
            session_id: &room.session_id,
            owner: &room.owner,
            target_agent_id: Some(&agent),
            goal_id: &before.goal.as_ref().unwrap().id,
            revision: before.revision,
            action: "edit",
            value: Some("Updated objective while running".into()),
            sudo: None,
        })
        .await
        .expect("editing a running goal should succeed");
    assert_eq!(edited.state, ExecutionState::Working);
    assert!(!edited.goal.as_ref().unwrap().paused);
    assert_eq!(
        edited.goal.as_ref().unwrap().objective,
        "Updated objective while running"
    );
    let next_prompt = edited
        .pending_prompt_id
        .clone()
        .unwrap_or_else(|| edited.prompt_id.clone());
    assert_ne!(
        next_prompt, before.prompt_id,
        "editing a running goal must move on to a new continuation prompt"
    );
    assert!(
        crate::durable_state::agent_lifecycle::goals::is_goal_continuation_prompt_id(&next_prompt),
        "expected goal continuation prompt id, got {next_prompt}"
    );

    // The old turn is stopped; once it settles, the new edited continuation is promoted automatically.
    room.turn_ends(&agent).await;
    let session = room
        .runtime
        .owned
        .session_store
        .get_session(&room.session_id)
        .unwrap();
    let (active, queued) = room
        .runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent);
    let next = active
        .or_else(|| queued.into_iter().next())
        .expect("the updated objective turn must be promoted or queued");
    assert_eq!(next.id(), next_prompt);
    assert!(
        next.prompt().contains("Updated objective while running"),
        "expected updated objective in continuation prompt, got: {}",
        next.prompt()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn editing_a_paused_goal_keeps_it_paused_without_starting_a_turn() {
    let room = Room::with_led_agents(1).await;
    let agent = room.led[0].clone();
    room.start_goal(&agent, crate::session::unix_epoch_ms());
    let session = room
        .runtime
        .owned
        .session_store
        .get_session(&room.session_id)
        .unwrap();
    let (_, queued_items) = room
        .runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent);
    room.runtime
        .owned
        .cancel_queued_prompt_of_any_window(
            &room.session_id,
            &agent,
            queued_items[0].source_attachment_id(),
            &waiting_of(&agent),
        )
        .unwrap();

    let paused = room.pause_goal().await.expect("pause should succeed");
    assert_eq!(paused.state, ExecutionState::Blocked);
    assert!(paused.goal.as_ref().unwrap().paused);
    room.turn_ends(&agent).await;

    let edited = room
        .runtime
        .control_goal_for_owner(super::super::super::agent_goal_runtime::GoalControlInput {
            session_id: &room.session_id,
            owner: &room.owner,
            target_agent_id: Some(&agent),
            goal_id: &paused.goal.as_ref().unwrap().id,
            revision: paused.revision,
            action: "edit",
            value: Some("Updated while paused".into()),
            sudo: None,
        })
        .await
        .expect("editing a paused goal should succeed");
    assert_eq!(edited.state, ExecutionState::Blocked);
    assert!(edited.goal.as_ref().unwrap().paused);
    assert_eq!(
        edited.goal.as_ref().unwrap().objective,
        "Updated while paused"
    );
    assert!(edited.pending_prompt_id.is_none());
    let (active, queued) = room.prompts(&agent);
    assert!(active.is_none(), "paused goal edit must not start a turn");
    assert!(
        queued.is_empty(),
        "paused goal edit must not queue a turn: {queued:?}"
    );
}
