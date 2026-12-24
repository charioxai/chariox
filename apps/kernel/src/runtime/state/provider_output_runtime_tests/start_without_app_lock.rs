//! Row 1514: starting the provider for a prompt waits for that provider's server. The wait holds
//! back only that prompt: the app stays free for every other request, the prompt starts exactly
//! once, and a stop during the start stands.
use super::*;
use crate::provider::{ProviderInitializationHold, ProviderRunState};
use crate::session::PromptSubmissionOutcome;
use std::time::Duration;

/// Far below the hold's limit: a request that waited for the held start misses it.
const PROMPT_ANSWER: Duration = Duration::from_secs(5);
const HOLD_LIMIT: Duration = Duration::from_secs(20);

struct Room {
    runtime: KernelRuntimeState,
    session: String,
    attachment: String,
    agents: Vec<String>,
    _workspace: crate::test_support::TestWorktree,
}

impl Room {
    /// `count` idle agents, none of which has a provider process.
    fn new(count: usize) -> Self {
        let workspace = crate::test_support::TestWorktree::new("start-without-app-lock");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, first) = crate::app::KernelSessionService::new(&mut app)
            .create_session(workspace.session_request().with_agent_defaults(
                crate::session::SessionAgentDefaults {
                    provider: "dev-stub".into(),
                    ..Default::default()
                },
            ))
            .unwrap();
        let mut agents = vec![first.id().to_string()];
        for _ in 1..count {
            let agent = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(crate::agent::CreateAgentRequest::new(
                    session.id(),
                    "dev-stub",
                ))
                .unwrap();
            agents.push(agent.id().to_string());
        }
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "start-without-app-lock",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        Self {
            runtime: router.runtime_state(),
            session: session.id().to_string(),
            attachment: attachment.id().to_string(),
            agents,
            _workspace: workspace,
        }
    }

    fn submit(
        &self,
        agent: &str,
        text: &str,
        force_queue: bool,
    ) -> tokio::task::JoinHandle<Result<crate::app::KernelPromptSubmission, DaemonError>> {
        let runtime = self.runtime.clone();
        let prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: self.session.clone(),
            prompt: crate::session::PromptQueueItem::new(
                text,
                &self.attachment,
                agent,
                text,
                crate::session::PromptStatus::Queued,
            ),
            force_queue,
            refresh_projection: true,
        };
        tokio::spawn(async move { runtime.submit_prepared_prompt(prepared).await })
    }

    fn active(&self, agent: &str) -> Option<String> {
        let session = self.runtime.owned.session_store.get_session(&self.session);
        self.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session.unwrap(), agent)
            .map(|prompt| prompt.prompt().to_string())
    }

    fn queued(&self, agent: &str) -> Vec<String> {
        let session = self.runtime.owned.session_store.get_session(&self.session);
        self.runtime
            .owned
            .prompt_state_owner
            .state_parts(&session.unwrap(), agent)
            .1
            .iter()
            .map(|prompt| prompt.prompt().to_string())
            .collect()
    }

    fn run_states(&self, agent: &str) -> Vec<ProviderRunState> {
        let runs = self.runtime.owned.provider_store.list_runs();
        runs.into_iter()
            .filter(|run| run.agent_instance_id() == Some(agent))
            .map(|run| run.state())
            .collect()
    }

    async fn app_answers(&self) -> bool {
        let request = self
            .runtime
            .with_app_side_effect(|app| app.agents().list_agents().len());
        tokio::time::timeout(PROMPT_ANSWER, request).await.is_ok()
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting until {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1514_a_prompt_whose_provider_does_not_answer_holds_back_no_other_request() {
    let room = Room::new(2);
    let (slow, other) = (room.agents[0].as_str(), room.agents[1].as_str());
    let hold = ProviderInitializationHold::install(slow, HOLD_LIMIT);
    let submission = room.submit(slow, "slow start", false);
    until("the slow provider's start is held", || hold.holding()).await;

    let app_answered = room.app_answers().await;
    let other_started = tokio::time::timeout(PROMPT_ANSWER, room.submit(other, "go", false)).await;
    let still_held = hold.holding();
    hold.release();
    let started = submission.await.unwrap().unwrap();

    assert!(app_answered, "a request waited for the held start");
    assert!(
        matches!(
            other_started.expect("another agent's prompt waited for the held start"),
            Ok(Ok(submission)) if matches!(submission.outcome, PromptSubmissionOutcome::Started { .. })
        ),
        "another agent's prompt starts meanwhile"
    );
    assert!(still_held, "both were answered while the start was held");
    assert!(matches!(
        started.outcome,
        PromptSubmissionOutcome::Started { .. }
    ));
    assert_eq!(room.active(slow).as_deref(), Some("slow start"));
    assert_eq!(room.run_states(slow), [ProviderRunState::Running]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1514_two_prompts_during_one_start_share_its_process_and_run_once_each() {
    let room = Room::new(1);
    let agent = room.agents[0].as_str();
    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let first = room.submit(agent, "first", false);
    until("the start is held", || hold.holding()).await;
    let second = tokio::time::timeout(PROMPT_ANSWER, room.submit(agent, "second", false)).await;
    assert!(
        matches!(
            second.expect("the second prompt waited for the held start"),
            Ok(Ok(submission)) if matches!(submission.outcome, PromptSubmissionOutcome::Queued { .. })
        ),
        "a prompt that arrives during the start is queued"
    );
    hold.release();
    first.await.unwrap().unwrap();

    until("one of the prompts runs", || room.active(agent).is_some()).await;
    let mut prompts = room.queued(agent);
    prompts.extend(room.active(agent));
    prompts.sort();
    assert_eq!(prompts, ["first", "second"], "each prompt is kept once");
    assert_eq!(room.run_states(agent), [ProviderRunState::Running]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1514_a_stop_during_the_start_ends_the_run_and_its_prompt_never_runs() {
    let room = Room::new(1);
    let agent = room.agents[0].clone();
    let hold = ProviderInitializationHold::install(&agent, HOLD_LIMIT);
    let submission = room.submit(&agent, "stopped", false);
    until("the start is held", || hold.holding()).await;
    let stop = room
        .runtime
        .with_app_side_effect(|app| app.end_agent_provider_run(&room.session, &agent));
    tokio::time::timeout(PROMPT_ANSWER, stop)
        .await
        .expect("the stop waited for the held start")
        .unwrap();
    hold.release();

    let refused = submission
        .await
        .unwrap()
        .map(|submission| submission.outcome);
    assert!(
        matches!(refused, Err(DaemonError::InvalidProviderRunState { .. })),
        "the stopped start is reported to its sender: {refused:?}"
    );
    assert_eq!(room.active(&agent), None);
    assert!(room.queued(&agent).is_empty());
    assert_eq!(room.run_states(&agent), [ProviderRunState::Ended]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_419_stop_command_during_provider_start_does_not_wait_behind_submit() {
    stop_command_during_provider_start(false).await;
}

/// With Room agent tools the prompt being started already has its task.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_419_stop_command_with_room_agent_tools_ends_the_start_and_its_task() {
    stop_command_during_provider_start(true).await;
}

async fn stop_command_during_provider_start(room_agent_tools: bool) {
    let workspace = crate::test_support::TestWorktree::new("row-419-stop-during-start");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = room_agent_tools;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request().with_agent_defaults(
            crate::session::SessionAgentDefaults {
                provider: "dev-stub".into(),
                ..Default::default()
            },
        ))
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row-419-stop-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();

    let hold = ProviderInitializationHold::install(&agent_id, HOLD_LIMIT);
    let submit_router = router.clone();
    let submit_req =
        crate::local::LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            session_id: session_id.clone(),
            attachment_id: attachment_id.clone(),
            target_agent_id: Some(agent_id.clone()),
            prompt: "waiting for opencode start".into(),
            attachments: Vec::new(),
        });
    let submit = tokio::spawn(async move {
        let cmd = crate::runtime::command::KernelCommand::from_local_request(
            "row-419-submit",
            None,
            None,
            &submit_req,
        );
        submit_router.dispatch(cmd, submit_req).await
    });
    until("the provider start is held", || hold.holding()).await;

    let stop_req = crate::local::LocalDaemonRequest::CancelActivePrompt(
        crate::local::CancelActivePromptRequest {
            session_id: session_id.clone(),
            attachment_id: attachment_id.clone(),
            target_agent_id: Some(agent_id.clone()),
            expected_prompt_id: None,
            expected_stop_ends: None,
        },
    );
    let stop_cmd = crate::runtime::command::KernelCommand::from_local_request(
        "row-419-stop",
        None,
        None,
        &stop_req,
    );
    let stop_response =
        tokio::time::timeout(Duration::from_secs(2), router.dispatch(stop_cmd, stop_req))
            .await
            .expect("Stop must not wait behind the starting provider handshake")
            .expect("Stop during provider start must succeed");
    let answered = match &stop_response {
        crate::local::LocalDaemonResponse::NothingToStop { .. } => !room_agent_tools,
        crate::local::LocalDaemonResponse::AgentTaskUpdated { task, .. } => {
            room_agent_tools
                && task.state == crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
        }
        _ => false,
    };
    assert!(answered, "unexpected Stop response: {stop_response:?}");

    let submit_result = tokio::time::timeout(Duration::from_secs(2), submit)
        .await
        .expect("SubmitPrompt must unblock promptly when its starting run is stopped")
        .unwrap();
    let Ok(crate::local::LocalDaemonResponse::PromptSubmitted {
        outcome: PromptSubmissionOutcome::Started { prompt },
        ..
    }) = &submit_result
    else {
        panic!("a stopped start must read as a stopped turn: {submit_result:?}");
    };
    assert_eq!(prompt.target_agent_id(), agent_id);
    let stopped_prompt_id = prompt.id().to_string();

    hold.release();

    let runtime = router.runtime_state();
    let states: Vec<_> = runtime
        .owned
        .provider_store
        .list_runs()
        .into_iter()
        .filter(|run| run.agent_instance_id() == Some(agent_id.as_str()))
        .map(|run| run.state())
        .collect();
    assert_eq!(states, [ProviderRunState::Ended]);
    let snapshot = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    assert!(runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&snapshot, &agent_id)
        .is_none());
    assert_eq!(
        settled_as(&runtime, &session_id, &agent_id, &stopped_prompt_id).await,
        "cancelled"
    );
    drop(hold);

    // The next message starts the agent again and runs.
    let next = crate::local::LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        session_id: session_id.clone(),
        attachment_id,
        target_agent_id: Some(agent_id.clone()),
        prompt: "the next message".into(),
        attachments: Vec::new(),
    });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "row-419-next",
        None,
        None,
        &next,
    );
    let answer = tokio::time::timeout(PROMPT_ANSWER, router.dispatch(command, next))
        .await
        .expect("the next message is answered")
        .expect("the next message runs");
    assert!(
        matches!(
            &answer,
            crate::local::LocalDaemonResponse::PromptSubmitted {
                outcome: PromptSubmissionOutcome::Started { prompt },
                ..
            } if prompt.id() != stopped_prompt_id
        ),
        "{answer:?}"
    );
}

/// How the stored history says the turn of `prompt_id` ended.
async fn settled_as(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    prompt_id: &str,
) -> String {
    let load = || {
        runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(session_id, agent_id, prompt_id)
            .unwrap()
    };
    until("the turn's end is in the history", || load().is_some()).await;
    load().unwrap().metadata[crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY]
        .as_str()
        .unwrap()
        .to_string()
}

/// A queued message whose agent is stopped while it starts ends as a stopped turn too; the one
/// behind it runs, and nobody reads the kernel's own words for the ended run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_419_a_stop_during_a_queued_prompts_start_ends_that_turn_and_the_next_one_runs() {
    let room = Room::new(1);
    let agent = room.agents[0].as_str();
    room.submit(agent, "first", true).await.unwrap().unwrap();
    room.submit(agent, "second", true).await.unwrap().unwrap();
    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let promotion = {
        let (runtime, session) = (room.runtime.clone(), room.session.clone());
        let agent = agent.to_string();
        tokio::spawn(async move {
            runtime
                .advance_project_queued_prompt_after_settlement(&session, &agent)
                .await
        })
    };
    until("the queued prompt's start is held", || hold.holding()).await;
    let run_id = room
        .runtime
        .starting_run_id_without_active_prompt(&room.session, agent)
        .expect("the held start is Starting");
    assert!(room
        .runtime
        .end_starting_provider_run_for_stop(&room.session, agent, &room.attachment, &run_id)
        .await
        .unwrap());
    hold.release();
    drop(hold);

    let started = tokio::time::timeout(HOLD_LIMIT, promotion)
        .await
        .expect("the queue moves on after the Stop")
        .unwrap();
    assert_eq!(
        started.map(|prompt| prompt.prompt().to_string()).as_deref(),
        Some("second")
    );
    assert_eq!(room.active(agent).as_deref(), Some("second"));
    assert!(room.queued(agent).is_empty());
    assert_eq!(
        room.run_states(agent),
        [ProviderRunState::Ended, ProviderRunState::Running]
    );
    let entries = room
        .runtime
        .owned
        .operational_history_store
        .load_session_history_entries(&room.session, None)
        .unwrap();
    let texts: Vec<_> = entries.into_iter().map(|entry| entry.text).collect();
    let notices = texts.join("\n");
    assert!(
        texts.iter().any(|text| text == "first"),
        "the stopped message stays in the conversation: {notices}"
    );
    assert!(
        !notices.contains("finish prompt provider start"),
        "{notices}"
    );
}

/// Between the moment a stopped message becomes the turn and the moment its Stop ends it, the
/// watcher for ended provider runs may look: it must not report that turn as a crash.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_419_the_watcher_leaves_the_turn_of_a_stopped_start_to_its_stop() {
    let room = Room::new(1);
    let agent = room.agents[0].as_str();
    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let submission = room.submit(agent, "stopped", false);
    until("the provider start is held", || hold.holding()).await;
    let runtime = &room.runtime;
    let run_id = runtime
        .starting_run_id_without_active_prompt(&room.session, agent)
        .expect("the held start is Starting");
    assert!(runtime
        .end_starting_provider_run_for_stop(&room.session, agent, &room.attachment, &run_id)
        .await
        .unwrap());
    hold.release();
    drop(hold);
    submission.await.unwrap().unwrap();
    assert_eq!(room.active(agent), None);
    let stopped_by = runtime.start_stopped_by(&run_id).expect("who stopped it");

    let looked_at = crate::app::KernelPreparedPromptSubmission {
        session_id: room.session.clone(),
        prompt: crate::session::PromptQueueItem::new(
            "looked at",
            &room.attachment,
            agent,
            "looked at",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let admitted = runtime
        .owned
        .admit_prompt_of_stopped_start(&looked_at)
        .unwrap();
    let PromptSubmissionOutcome::Started { prompt } = &admitted.outcome else {
        panic!("the message is the agent's turn: {:?}", admitted.outcome);
    };
    runtime
        .reconcile_provider_run_exit(&room.session, &run_id)
        .await
        .unwrap();
    assert_eq!(room.active(agent).as_deref(), Some("looked at"));

    let end = || runtime.end_turn_of_stopped_start(&room.session, agent, prompt.id(), stopped_by);
    end().unwrap();
    assert_eq!(room.active(agent), None);
    assert_eq!(
        settled_as(runtime, &room.session, agent, prompt.id()).await,
        "cancelled"
    );
    end().expect("a turn another Stop has ended is over, not an error");
}

/// The cleanup of a failed start ends its run too: that is no Stop, and the sender reads the
/// provider's own error once the cleanup is done.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_419_a_failed_start_tells_its_sender_the_provider_error() {
    let room = Room::new(1);
    let agent = room.agents[0].as_str();
    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let submission = room.submit(agent, "provider fails", false);
    until("the provider start is held", || hold.holding()).await;
    let run_id = room
        .runtime
        .starting_run_id_without_active_prompt(&room.session, agent)
        .expect("the held start is Starting");
    let _failure = crate::provider::ProviderLifecycleFailureInjection::install(
        &run_id,
        crate::provider::ProviderLifecycleFailureStage::Bind,
    );
    hold.release();

    let refused = tokio::time::timeout(PROMPT_ANSWER, submission)
        .await
        .expect("a failed start must answer its sender")
        .unwrap()
        .map(|submission| submission.outcome);
    assert!(
        matches!(
            &refused,
            Err(DaemonError::ProviderProtocol { operation, .. })
                if *operation == "injected_provider_restart_binding"
        ),
        "the sender must read the provider's error: {refused:?}"
    );
    assert_eq!(room.run_states(agent), [ProviderRunState::Ended]);
    assert_eq!(room.active(agent), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_419_stop_rechecks_starting_run_at_app_lock_after_handshake_completes() {
    let room = Room::new(1);
    let agent = room.agents[0].as_str();
    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let submission = room.submit(agent, "hello after handshake", false);
    until("the provider start is held", || hold.holding()).await;

    // Initial check observes the Starting run before handshake completion.
    let observed_run_id = room
        .runtime
        .starting_run_id_without_active_prompt(&room.session, agent)
        .expect("Starting run with no active prompt must be observed");

    // Handshake completes between the initial check and the app-lock mutation boundary.
    hold.release();
    let submitted = tokio::time::timeout(PROMPT_ANSWER, submission)
        .await
        .expect("submit must finish after handshake")
        .unwrap()
        .expect("submit must succeed");
    assert!(matches!(
        submitted.outcome,
        PromptSubmissionOutcome::Started { .. }
    ));
    assert_eq!(room.run_states(agent), [ProviderRunState::Running]);
    assert_eq!(room.active(agent).as_deref(), Some("hello after handshake"));

    // The starting-only retirement must refuse to end the now-Running run so Stop falls through
    // to the ordinary active-prompt cancellation path.
    let ended_starting = room
        .runtime
        .end_starting_provider_run_for_stop(
            &room.session,
            agent,
            &room.attachment,
            &observed_run_id,
        )
        .await
        .expect("rechecking starting run at app-lock boundary must not fail");
    assert!(
        !ended_starting,
        "completed handshake must prevent starting-only teardown from ending a Running run"
    );
    assert_eq!(room.run_states(agent), [ProviderRunState::Running]);
    assert_eq!(room.active(agent).as_deref(), Some("hello after handshake"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1514_a_start_whose_sender_went_away_still_ends_starting() {
    let room = Room::new(1);
    let agent = room.agents[0].as_str();
    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let submission = room.submit(agent, "sender gone", false);
    until("the start is held", || hold.holding()).await;
    submission.abort();
    assert!(
        tokio::time::timeout(PROMPT_ANSWER, submission)
            .await
            .is_ok(),
        "the sender could not go away while the start was held"
    );
    hold.release();
    until("the run is live", || {
        room.run_states(agent) == [ProviderRunState::Running]
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1514_a_queued_prompt_starts_its_provider_once_and_holds_back_no_other_request() {
    let room = Room::new(1);
    let agent = room.agents[0].as_str();
    room.submit(agent, "queued", true).await.unwrap().unwrap();
    assert_eq!(room.queued(agent), ["queued"]);
    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let promote = || {
        let (runtime, session) = (room.runtime.clone(), room.session.clone());
        let agent = agent.to_string();
        tokio::spawn(async move {
            runtime
                .advance_project_queued_prompt_after_settlement(&session, &agent)
                .await
        })
    };
    let first = promote();
    until("the queued prompt's start is held", || hold.holding()).await;

    let app_answered = room.app_answers().await;
    let second = tokio::time::timeout(PROMPT_ANSWER, promote()).await;
    let still_held = hold.holding();
    hold.release();
    let started = first.await.unwrap();

    assert!(app_answered, "a request waited for the held start");
    assert!(
        matches!(second, Ok(Ok(None))),
        "a second promotion leaves the queue to the first: {second:?}"
    );
    assert!(still_held, "both were answered while the start was held");
    assert_eq!(
        started.map(|prompt| prompt.prompt().to_string()).as_deref(),
        Some("queued")
    );
    assert_eq!(room.active(agent).as_deref(), Some("queued"));
    assert!(room.queued(agent).is_empty());
    assert_eq!(room.run_states(agent), [ProviderRunState::Running]);
}
