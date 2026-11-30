//! Row 816: an idle agent costs the kernel nothing. With 30 working agents and 300 idle ones, a
//! supervision pass reads only the working agents' tasks, and a steer, a cancel and an agent
//! settings change each complete in a few seconds while that pass runs.
use super::*;
use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

const WORKING: usize = 30;
const IDLE: usize = 300;
const ROUND_TRIP: std::time::Duration = std::time::Duration::from_secs(3);

fn terminal_command(id: &str, request: &LocalDaemonRequest) -> KernelCommand {
    let mut command = KernelCommand::from_local_request(id, None, None, request);
    command.caller = command
        .caller
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    command
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thirty_working_and_three_hundred_idle_agents_keep_commands_quick_and_the_sweep_small() {
    let worktree = crate::test_support::TestWorktree::new("idle-agent-load");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, lead) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let room = session.id().to_owned();
    crate::test_support::admit_room_test_turn(&mut app, &room, lead.id());
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            &room,
            "client-idle-agent-load",
            ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap()
        .id()
        .to_owned();
    let mut working = vec![lead.id().to_owned()];
    let mut idle = Vec::new();
    for index in 1..WORKING + IDLE {
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&room, "dev-stub")
                    .with_alias(format!("agent{index}"))
                    .with_parent_agent_id(lead.id()),
            )
            .unwrap()
            .id()
            .to_owned();
        if index < WORKING {
            crate::test_support::admit_room_test_turn(&mut app, &room, &agent);
            working.push(agent);
        } else {
            idle.push(agent);
        }
    }
    let active: Vec<(String, String, String)> = working
        .iter()
        .map(|agent| {
            let session = app.sessions().get_session(&room).unwrap();
            let prompt = session
                .active_prompt_for_agent(agent)
                .unwrap()
                .id()
                .to_owned();
            let run = app
                .providers()
                .get_run_for_agent(&room, agent)
                .unwrap()
                .id()
                .to_owned();
            (agent.clone(), prompt, run)
        })
        .collect();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let runtime = router.runtime_state().clone();
    let publisher = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let store = runtime.durable_state_store();
    let now = crate::session::unix_epoch_ms();
    let mut working_tasks = Vec::new();
    for (agent, prompt, run) in &active {
        let crate::durable_state::agent_lifecycle::Outcome::Task(task) = store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: room.clone(),
                agent: agent.clone(),
                prompt: prompt.clone(),
                run: Some(run.clone()),
                now,
            })
            .unwrap()
        else {
            panic!("begun")
        };
        working_tasks.push(task);
    }
    // Each idle agent finished two turns; their ends were recorded with nothing left to wait on.
    for agent in &idle {
        for turn in 0..2 {
            let prompt = format!("agent-event-{agent}-{turn}");
            store
                .agent_lifecycle(Operation::Begin {
                    owner: "local".into(),
                    room: room.clone(),
                    agent: agent.clone(),
                    prompt: prompt.clone(),
                    run: Some(format!("run-{agent}")),
                    now,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Settle {
                    room: room.clone(),
                    agent: agent.clone(),
                    prompt,
                    run: format!("run-{agent}"),
                    has_answer: true,
                    cancelled: false,
                    now,
                })
                .unwrap();
        }
    }

    // The pass reads the working agents' tasks and nothing of the idle ones.
    let swept_agents = || -> std::collections::BTreeSet<String> {
        store
            .agent_tasks_to_sweep()
            .unwrap()
            .into_iter()
            .map(|task| task.agent_id)
            .collect()
    };
    let expected: std::collections::BTreeSet<String> = working.iter().cloned().collect();
    let settled = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while swept_agents() != expected {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        settled.is_ok(),
        "a sweep pass visits only the {WORKING} working agents, not {} of {IDLE} idle ones",
        swept_agents().difference(&expected).count()
    );
    assert_eq!(store.agent_tasks_to_sweep().unwrap().len(), WORKING);

    let sweep = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.sweep_agent_lifecycle_for_test().await })
    };
    // A steer into a working agent's turn.
    let (steered, steered_prompt, _) = &active[1];
    let started = std::time::Instant::now();
    let steer = runtime
        .steer_active_prompt(&crate::local::SteerActivePromptRequest {
            session_id: room.clone(),
            attachment_id: attachment.clone(),
            target_agent_id: steered.clone(),
            expected_active_prompt_id: steered_prompt.clone(),
            require_exact_turn: true,
            prompt: "a steer under load".into(),
            attachments: vec![],
        })
        .await;
    let steer_took = started.elapsed();
    assert!(
        steer_took < ROUND_TRIP,
        "steer took {steer_took:?}: {steer:?}"
    );
    // An agent settings change of an idle agent.
    let request = LocalDaemonRequest::UpdateAgentConfig(crate::local::UpdateAgentConfigRequest {
        session_id: room.clone(),
        agent_id: idle[0].clone(),
        execution_mode: Some(crate::provider::AgentExecutionMode::Plan),
        clear_execution_mode: false,
        permission_level: None,
        clear_permission_level: false,
        max_context_tokens: None,
        clear_max_context_tokens: false,
        workspace_id: None,
        clear_workspace_id: false,
        worktree_id: None,
        clear_worktree_id: false,
        usage_limit: None,
        reason: None,
    });
    let started = std::time::Instant::now();
    let settings = router
        .dispatch(terminal_command("idle-load-settings", &request), request)
        .await;
    let settings_took = started.elapsed();
    assert!(settings.is_ok(), "{settings:?}");
    assert!(
        settings_took < ROUND_TRIP,
        "settings took {settings_took:?}"
    );
    // The owner cancels a working agent's task.
    let cancelled = &working_tasks[2];
    let request = LocalDaemonRequest::CancelAgentTask(crate::local::CancelAgentTaskRequest {
        session_id: room.clone(),
        attachment_id: attachment.clone(),
        task_id: cancelled.task_id.clone(),
        revision: cancelled.revision,
    });
    let started = std::time::Instant::now();
    let cancel = router
        .dispatch(terminal_command("idle-load-cancel", &request), request)
        .await;
    let cancel_took = started.elapsed();
    assert!(cancel.is_ok(), "{cancel:?}");
    assert!(cancel_took < ROUND_TRIP, "cancel took {cancel_took:?}");
    assert_eq!(
        store.agent_task(&cancelled.task_id).unwrap().unwrap().state,
        ExecutionState::Cancelled
    );
    sweep.await.unwrap().unwrap();
    publisher.abort();
}
