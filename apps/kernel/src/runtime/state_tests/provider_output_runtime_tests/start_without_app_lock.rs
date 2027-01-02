// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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
        Self::with_config(count, crate::config::DaemonConfig::for_tests())
    }

    fn with_config(count: usize, config: crate::config::DaemonConfig) -> Self {
        let workspace = crate::test_support::TestWorktree::new("start-without-app-lock");
        let mut app = DaemonApp::bootstrap(config).unwrap();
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

    fn prepared(
        &self,
        agent: &str,
        text: &str,
        force_queue: bool,
    ) -> crate::app::KernelPreparedPromptSubmission {
        crate::app::KernelPreparedPromptSubmission {
            session_id: self.session.clone(),
            prompt: crate::session::PromptQueueItem::new(
                text.replace(' ', "-"),
                &self.attachment,
                agent,
                text,
                crate::session::PromptStatus::Queued,
            ),
            force_queue,
            refresh_projection: true,
        }
    }

    fn submit(
        &self,
        agent: &str,
        text: &str,
        force_queue: bool,
    ) -> tokio::task::JoinHandle<Result<crate::app::KernelPromptSubmission, DaemonError>> {
        let runtime = self.runtime.clone();
        let prepared = self.prepared(agent, text, force_queue);
        tokio::spawn(async move { runtime.submit_prepared_prompt(prepared).await })
    }

    /// Stops the agent while its start is held; the id of the run that was starting.
    async fn stop_held_start(&self, agent: &str, hold: ProviderInitializationHold) -> String {
        until("the provider start is held", || hold.holding()).await;
        let run_id = self
            .runtime
            .starting_run_id_without_active_prompt(&self.session, agent)
            .expect("the held start is Starting");
        assert!(self
            .runtime
            .end_starting_provider_run_for_stop(&self.session, agent, &self.attachment, &run_id)
            .await
            .unwrap());
        hold.release();
        run_id
    }

    /// The submission of a stopped start is an ordinary turn that ended as cancelled.
    async fn ended_as_stopped(
        &self,
        agent: &str,
        submission: tokio::task::JoinHandle<
            Result<crate::app::KernelPromptSubmission, DaemonError>,
        >,
    ) {
        let submitted = tokio::time::timeout(PROMPT_ANSWER, submission)
            .await
            .expect("the sender is answered at once")
            .unwrap()
            .expect("a stopped start is no error for its sender");
        let PromptSubmissionOutcome::Started { prompt } = &submitted.outcome else {
            panic!("a stopped start reads as a turn: {:?}", submitted.outcome);
        };
        assert_eq!(
            settled_as(&self.runtime, &self.session, agent, prompt.id()).await,
            "cancelled"
        );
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

    fn goal(
        &self,
        agent: &str,
    ) -> Option<crate::durable_state::agent_lifecycle::AgentTaskExecution> {
        let store = &self.runtime.owned.durable_state_store;
        let tasks = store.agent_tasks(Some(&self.session), Some(agent)).unwrap();
        tasks.into_iter().find(|task| task.goal.is_some())
    }

    /// The owner's button on the goal as the page shows it now.
    async fn press(&self, agent: &str, action: &str) -> Result<(), String> {
        let task = self.goal(agent).unwrap();
        let request = crate::local::SubmitPromptRequest {
            session_id: self.session.clone(),
            attachment_id: self.attachment.clone(),
            target_agent_id: Some(agent.into()),
            prompt: format!("/goal {action} {} {}", task.goal.unwrap().id, task.revision),
            attachments: vec![],
        };
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let answer = self.runtime.control_goal_prompt(&request, owner);
        tokio::time::timeout(PROMPT_ANSWER, answer)
            .await
            .map_err(|_| format!("{action} waited for the held start"))?
            .map(drop)
            .map_err(|error| error.to_string())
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
        texts.iter().any(|text| text.trim_end() == "first"),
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
    let run_id = room.stop_held_start(agent, hold).await;
    room.ended_as_stopped(agent, submission).await;
    assert_eq!(room.active(agent), None);
    let runtime = &room.runtime;
    let stopped_by = runtime.start_stopped_by(&run_id).expect("who stopped it");

    let admitted = runtime
        .owned
        .admit_prompt_of_stopped_start(&room.prepared(agent, "looked at", false))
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

/// A message that arrives during the start waits behind it. A Stop ends only the message being
/// started, and the waiting one runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_419_a_message_queued_during_the_stopped_start_runs_next() {
    let room = Room::new(1);
    let agent = room.agents[0].as_str();
    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let stopped = room.submit(agent, "stopped", false);
    until("the provider start is held", || hold.holding()).await;
    let waiting = room.submit(agent, "waiting", false).await.unwrap().unwrap();
    assert!(matches!(
        waiting.outcome,
        PromptSubmissionOutcome::Queued { .. }
    ));
    room.stop_held_start(agent, hold).await;
    room.ended_as_stopped(agent, stopped).await;

    until("the waiting message runs", || {
        room.active(agent).as_deref() == Some("waiting")
    })
    .await;
    assert!(room.queued(agent).is_empty());
    assert_eq!(
        room.run_states(agent),
        [ProviderRunState::Ended, ProviderRunState::Running]
    );
}

/// The Project's Environment changed since the agent's run started, so its next message starts a
/// new run: a Stop during that start ends the message like any other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_419_a_stop_during_the_start_after_an_environment_change_ends_the_turn() {
    use crate::project_environment::*;
    let room = Room::new(1);
    let agent = room.agents[0].as_str();
    room.submit(agent, "first", false).await.unwrap().unwrap();
    let owned = &room.runtime.owned;
    let run = owned
        .provider_store
        .get_run_for_agent(&room.session, agent)
        .unwrap();
    room.runtime
        .settle_owned_provider_prompt(&room.session, run.id(), true, false, true)
        .await
        .unwrap();
    assert_eq!(room.active(agent), None);
    assert_eq!(room.run_states(agent), [ProviderRunState::Running]);
    let session = owned.session_store.get_session(&room.session).unwrap();
    ProjectEnvironmentStore::new(
        &owned
            .config_projection
            .snapshot()
            .private_runtime_state_root(),
    )
    .save(
        session.project_id(),
        0,
        ProjectEnvironmentRecord {
            schema: PROJECT_ENVIRONMENT_SCHEMA,
            variables: "APP_LABEL=changed".into(),
            ..Default::default()
        },
    )
    .unwrap();

    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let stopped = room.submit(agent, "stopped", false);
    room.stop_held_start(agent, hold).await;
    room.ended_as_stopped(agent, stopped).await;
    assert_eq!(room.active(agent), None);
    assert_eq!(
        room.run_states(agent),
        [ProviderRunState::Ended, ProviderRunState::Ended]
    );
    room.submit(agent, "next", false).await.unwrap().unwrap();
    assert_eq!(room.active(agent).as_deref(), Some("next"));
}

/// After a failed turn the next queued message starts a new run: a Stop during that start ends
/// this message, and the one behind it runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_419_a_stop_during_the_start_after_a_failed_turn_moves_the_queue_on() {
    let room = Room::new(1);
    let agent = room.agents[0].as_str();
    room.submit(agent, "fails", false).await.unwrap().unwrap();
    room.submit(agent, "stopped", false).await.unwrap().unwrap();
    room.submit(agent, "behind", false).await.unwrap().unwrap();
    assert_eq!(room.queued(agent), ["stopped", "behind"]);
    let run = room
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&room.session, agent)
        .unwrap();
    room.runtime
        .with_app_side_effect(|app| app.end_agent_provider_run(&room.session, agent))
        .await
        .unwrap();
    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let failing = {
        let (runtime, session) = (room.runtime.clone(), room.session.clone());
        tokio::spawn(async move {
            let failure = crate::provider::ProviderRunTermination::explicit_provider_error(
                "dev-stub",
                "a made-up failure",
                crate::session::unix_epoch_ms(),
            );
            runtime
                .fail_provider_run_for_test(&session, run.id(), failure)
                .await
        })
    };
    room.stop_held_start(agent, hold).await;
    tokio::time::timeout(PROMPT_ANSWER, failing)
        .await
        .expect("the failure settles after the Stop")
        .unwrap()
        .expect("a Stop is no error of the failed turn's settlement");

    until("the message behind it runs", || {
        room.active(agent).as_deref() == Some("behind")
    })
    .await;
    assert!(room.queued(agent).is_empty());
    let entries = room
        .runtime
        .owned
        .operational_history_store
        .load_session_history_entries(&room.session, None)
        .unwrap();
    let texts: Vec<_> = entries.into_iter().map(|entry| entry.text).collect();
    assert!(
        texts.iter().any(|text| text.trim_end() == "stopped"),
        "{texts:?}"
    );
    assert!(
        !texts.join("\n").contains("finish prompt provider start"),
        "{texts:?}"
    );
}

/// A Stop that could not end the start leaves an ordinary run: the message runs on it, and a
/// message whose start was stopped then has no place as the turn and says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_419_a_stop_that_fails_leaves_an_ordinary_run() {
    let room = Room::new(1);
    let agent = room.agents[0].as_str();
    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let submission = room.submit(agent, "runs", false);
    until("the provider start is held", || hold.holding()).await;
    let runtime = &room.runtime;
    let run_id = runtime
        .starting_run_id_without_active_prompt(&room.session, agent)
        .expect("the held start is Starting");
    {
        let _failure = crate::provider::ProviderLifecycleFailureInjection::install(
            &run_id,
            crate::provider::ProviderLifecycleFailureStage::End,
        );
        runtime
            .end_starting_provider_run_for_stop(&room.session, agent, &room.attachment, &run_id)
            .await
            .expect_err("the injected failure");
    }
    assert!(runtime.start_stopped_by(&run_id).is_none());
    hold.release();
    submission.await.unwrap().unwrap();
    assert_eq!(room.active(agent).as_deref(), Some("runs"));

    let late = runtime
        .owned
        .admit_prompt_of_stopped_start(&room.prepared(agent, "late", false));
    let refused = late.err().expect("another turn runs").to_string();
    assert!(
        refused.contains("stopped before its agent was ready"),
        "{refused}"
    );
    assert_eq!(room.active(agent).as_deref(), Some("runs"));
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

/// Row 1649: Pause and Resume while the goal's first message still waits for its agent to start.
/// A Resume let through there sent the work a second time beside that message, and the goal
/// blocked for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1649_resume_is_refused_until_the_goals_first_message_arrived() {
    use crate::durable_state::agent_lifecycle::ExecutionState;
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let room = Room::with_config(1, config);
    let agent = room.agents[0].as_str();
    let hold = ProviderInitializationHold::install(agent, HOLD_LIMIT);
    let submission = room.submit(agent, "/goal write the report", false);
    until("the start is held", || hold.holding()).await;

    let paused = room.press(agent, "pause").await;
    let early = room.press(agent, "resume").await;
    let after_early = room.goal(agent).unwrap();
    let still_held = hold.holding();
    hold.release();
    let first = submission.await.unwrap().unwrap();

    assert_eq!(paused, Ok(()));
    assert!(still_held, "both were pressed while the agent was starting");
    let refused = early.expect_err("Resume was let through before the first message arrived");
    assert!(
        refused.contains("Wait until it has started, then press Resume again"),
        "the refusal says what to do: {refused}"
    );
    assert_eq!(after_early.state, ExecutionState::Blocked);
    assert!(after_early.goal.unwrap().paused, "the goal stays paused");

    let lanes = room.runtime.provider_runtime_lanes.clone();
    let dispatch = first.dispatch.expect("the first message has its turn");
    room.runtime.spawn_prompt_dispatch(dispatch, lanes);

    until("the paused goal's first message is stopped", || {
        room.active(agent).is_none() && room.queued(agent).is_empty()
    })
    .await;
    assert_eq!(room.press(agent, "resume").await, Ok(()));
    let resumed = room.goal(agent).unwrap();
    assert_eq!(resumed.state, ExecutionState::Working);
    until("the resumed goal runs", || room.active(agent).is_some()).await;
    assert_ne!(
        room.active(agent).as_deref(),
        Some("write the report"),
        "the first message does not run beside the resumed goal"
    );
    assert!(room.queued(agent).is_empty(), "the work is sent once");
}

/// Row 2092: while a provider run is starting for a message, another device or reloaded view
/// sees the agent as working in both session agent_activity and the Room list, and stopping the
/// start returns both to idle. An idle launch without a message stays idle.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2092_another_device_sees_starting_agent_as_working_in_activity_and_room_list() {
    use crate::runtime::projection::{AgentPromptRuntimeStatus, AgentRuntimeStatus};
    use crate::runtime::room_list_projection::{
        build_room_list_snapshot_from_cached_shared, RoomListCaller,
        RoomListSessionSummaryProjectionStore,
    };
    let room = Room::new(2);
    let (starting_agent, idle_agent) = (room.agents[0].as_str(), room.agents[1].as_str());
    let summary_projection = RoomListSessionSummaryProjectionStore::default();
    let config_projection = room.runtime.owned.config_projection.clone();
    let caller = RoomListCaller::new(crate::session::DEFAULT_LOCAL_USER_ID, &config_projection);
    let room_list = || {
        let (sessions, working_agents, session_revision, working_generation) =
            room.runtime.owned.session_projection.room_list_snapshot();
        let sessions = sessions.unwrap_or_default();
        build_room_list_snapshot_from_cached_shared(
            sessions.as_ref(),
            session_revision,
            &summary_projection,
            &room.runtime.owned.metaagent_events,
            working_generation,
            &working_agents,
            &[],
            &[],
            Vec::new(),
            false,
            None,
            crate::local::RelayStatus {
                local_daemon_protocol_version: crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                runtime_process_identity: None,
                capabilities: Vec::new(),
                configured: false,
                connected: false,
                relay_url: None,
                registration_refused: None,
                relay_token_configured: false,
                daemon_id: "daemon".to_string(),
                machine_id: "machine".to_string(),
                machine_alias: None,
                os_machine_name: None,
                machine_name_chosen: false,
            },
            Vec::new(),
            Vec::new(),
            Vec::new(),
            crate::session::unix_epoch_ms(),
            &caller,
        )
        .expect("room list snapshot builds")
    };

    // Before submitting: both agents are idle in agent_activity and in the Room list.
    let session = room.runtime.owned.session_snapshot(&room.session).unwrap();
    let before_activity = room.runtime.agent_activity_for_session(&session);
    assert_eq!(
        before_activity[starting_agent].status,
        AgentRuntimeStatus::Idle
    );
    assert!(!before_activity[starting_agent].busy);
    let before_list = room_list();
    let before_room = before_list
        .sessions
        .iter()
        .find(|s| s.id == room.session)
        .unwrap();
    assert_eq!(before_room.activity.working_agent_count, 0);

    let seq_before = room.runtime.owned.session_projection.change_sequence();
    let session_seq_before = room
        .runtime
        .owned
        .session_projection
        .session_change_sequence(&room.session);

    let hold = ProviderInitializationHold::install(starting_agent, HOLD_LIMIT);
    let submission = room.submit(starting_agent, "hello while starting", false);
    until("the start is held", || hold.holding()).await;

    // Subscriptions were notified and both projections report the starting agent as working.
    assert!(
        room.runtime.owned.session_projection.change_sequence() > seq_before,
        "room list subscribers must wake when a prompt starts a provider run"
    );
    assert!(
        room.runtime
            .owned
            .session_projection
            .session_change_sequence(&room.session)
            > session_seq_before,
        "session subscribers must wake when a prompt starts a provider run"
    );
    let during_session = room.runtime.owned.session_snapshot(&room.session).unwrap();
    let during_activity = room.runtime.agent_activity_for_session(&during_session);
    let entry = &during_activity[starting_agent];
    assert_eq!(entry.status, AgentRuntimeStatus::Working);
    assert!(entry.busy);
    assert_eq!(entry.prompt_status, AgentPromptRuntimeStatus::Dispatching);
    assert!(entry.active_turn.is_none());
    assert!(!entry.unread_idle_output);
    assert!(!entry.waiting);
    assert_eq!(during_activity[idle_agent].status, AgentRuntimeStatus::Idle);
    assert!(!during_activity[idle_agent].busy);

    let lightweight = room
        .runtime
        .agent_activity_status_for_session(&during_session);
    assert_eq!(
        lightweight[starting_agent].status,
        AgentRuntimeStatus::Working
    );
    assert!(lightweight[starting_agent].busy);

    let during_list = room_list();
    let during_room = during_list
        .sessions
        .iter()
        .find(|s| s.id == room.session)
        .unwrap();
    let starting_summary = during_room
        .agents
        .iter()
        .find(|agent| agent.id == starting_agent)
        .unwrap();
    let idle_summary = during_room
        .agents
        .iter()
        .find(|agent| agent.id == idle_agent)
        .unwrap();
    assert!(starting_summary.activity.working);
    assert!(!starting_summary.activity.waiting);
    assert!(!starting_summary.activity.unread_idle_output);
    assert_eq!(during_room.activity.working_agent_count, 1);
    assert!(!idle_summary.activity.working);

    // Stopping the starting run settles the turn as cancelled and returns both views to idle.
    room.stop_held_start(starting_agent, hold).await;
    room.ended_as_stopped(starting_agent, submission).await;

    let after_session = room.runtime.owned.session_snapshot(&room.session).unwrap();
    let after_activity = room.runtime.agent_activity_for_session(&after_session);
    assert_eq!(
        after_activity[starting_agent].status,
        AgentRuntimeStatus::Idle
    );
    assert!(!after_activity[starting_agent].busy);
    let after_list = room_list();
    let after_room = after_list
        .sessions
        .iter()
        .find(|s| s.id == room.session)
        .unwrap();
    assert_eq!(after_room.activity.working_agent_count, 0);
    assert!(
        !after_room
            .agents
            .iter()
            .find(|agent| agent.id == starting_agent)
            .unwrap()
            .activity
            .working
    );
}

/// Row 2058: Pressing Stop while `SubmitPrompt` is still fetching the OpenCode model list — before
/// the agent's own provider run enters `Starting` — must answer immediately and settle the prompt
/// as stopped without waiting for the catalog fetch or starting the agent's OpenCode server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2058_stop_during_opencode_catalog_fetch_before_server_start_answers_immediately() {
    crate::test_support::isolated_env_test!();
    use std::os::unix::fs::PermissionsExt;

    let worktree = crate::test_support::TestWorktree::new("row2058-stop-before-start");
    let started_marker = worktree.path().join("catalog-started");
    let release_marker = worktree.path().join("catalog-release");
    let fake_opencode = worktree.path().join("fake-opencode.sh");
    let script = format!(
        "#!/bin/sh\n\
         for a in \"$@\"; do\n\
           if [ \"$a\" = serve ]; then\n\
             echo started > \"{}\"\n\
             i=0\n\
             while [ ! -f \"{}\" ] && [ \"$i\" -lt 300 ]; do\n\
               sleep 0.05\n\
               i=$((i + 1))\n\
             done\n\
             exit 1\n\
           fi\n\
         done\n\
         exit 0\n",
        started_marker.display(),
        release_marker.display(),
    );
    std::fs::write(&fake_opencode, script).unwrap();
    std::fs::set_permissions(&fake_opencode, std::fs::Permissions::from_mode(0o755)).unwrap();

    struct RestoreEnv {
        key: &'static str,
        previous: Option<std::ffi::OsString>,
        release_marker: std::path::PathBuf,
    }
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            let _ = std::fs::write(&self.release_marker, "release");
            match self.previous.take() {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }
    let _restore = RestoreEnv {
        key: "CHARIOX_OPENCODE_BIN",
        previous: std::env::var_os("CHARIOX_OPENCODE_BIN"),
        release_marker: release_marker.clone(),
    };
    std::env::set_var("CHARIOX_OPENCODE_BIN", &fake_opencode);

    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request().with_agent_defaults(
            crate::session::SessionAgentDefaults {
                provider: "opencode".into(),
                account_profile: Some("default".into()),
                model: Some("opencode/big-pickle".into()),
                ..Default::default()
            },
        ))
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row2058-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let router = Arc::new(
        crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ),
    );
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();

    let submit_router = Arc::clone(&router);
    let submit_req =
        crate::local::LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            session_id: session_id.clone(),
            attachment_id: attachment_id.clone(),
            target_agent_id: Some(agent_id.clone()),
            prompt: "hello before server starts".into(),
            attachments: Vec::new(),
        });
    let submit = tokio::spawn(async move {
        let cmd = crate::runtime::command::KernelCommand::from_local_request(
            "row2058-submit",
            None,
            None,
            &submit_req,
        );
        submit_router.dispatch(cmd, submit_req).await
    });

    until("OpenCode catalog fetch started", || started_marker.exists()).await;
    let runtime = router.runtime_state();
    assert!(
        runtime
            .starting_run_id_without_active_prompt(&session_id, &agent_id)
            .is_none(),
        "no Starting provider run exists yet while fetching the OpenCode model list"
    );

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
        "row2058-stop",
        None,
        None,
        &stop_req,
    );
    let stop_response =
        tokio::time::timeout(Duration::from_secs(2), router.dispatch(stop_cmd, stop_req))
            .await
            .expect("Stop must not wait behind the OpenCode catalog fetch")
            .expect("Stop before server start must succeed");
    let crate::local::LocalDaemonResponse::AgentTaskUpdated { task, .. } = &stop_response else {
        panic!("expected AgentTaskUpdated (AgentWorkUpdated) when stopping during pre-start preparation, got: {stop_response:?}");
    };
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
        "early Stop must cancel the admitted task rather than reporting NothingToStop"
    );

    let submit_result = tokio::time::timeout(Duration::from_secs(2), submit)
        .await
        .expect("SubmitPrompt must unblock promptly when stopped during catalog fetch")
        .unwrap();
    let Ok(crate::local::LocalDaemonResponse::PromptSubmitted {
        outcome: PromptSubmissionOutcome::Started { prompt },
        ..
    }) = &submit_result
    else {
        panic!(
            "a prompt stopped before server start must settle as a stopped turn: {submit_result:?}"
        );
    };
    assert_eq!(prompt.target_agent_id(), agent_id);
    assert_eq!(task.prompt_id, prompt.id());
    assert_eq!(
        runtime
            .owned
            .durable_state_store
            .agent_task(prompt.id())
            .unwrap()
            .expect("cancelled task stays recorded")
            .state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
    );
    assert!(
        runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .is_none(),
        "stopping during catalog fetch must not start the agent's own OpenCode server"
    );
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
    // Release the background catalog probe so its stub script exits before TestWorktree drops.
    let _ = std::fs::write(&release_marker, "release");
    tokio::time::sleep(Duration::from_millis(150)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2058_pre_start_error_withdraws_admitted_agent_task() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row2058-pre-start-err");
    let failing_bin = worktree.path().join("missing-opencode");
    struct RestoreEnv {
        key: &'static str,
        previous: Option<std::ffi::OsString>,
    }
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }
    let _restore = RestoreEnv {
        key: "CHARIOX_OPENCODE_BIN",
        previous: std::env::var_os("CHARIOX_OPENCODE_BIN"),
    };
    std::env::set_var("CHARIOX_OPENCODE_BIN", &failing_bin);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request().with_agent_defaults(
            crate::session::SessionAgentDefaults {
                provider: "opencode".into(),
                account_profile: Some("default".into()),
                model: Some("opencode/big-pickle".into()),
                ..Default::default()
            },
        ))
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row2058-err-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let router = Arc::new(
        crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ),
    );
    let submit_req =
        crate::local::LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(agent.id().to_string()),
            prompt: "fails before server start".into(),
            attachments: Vec::new(),
        });
    let cmd = crate::runtime::command::KernelCommand::from_local_request(
        "row2058-err-submit",
        None,
        None,
        &submit_req,
    );
    let err = tokio::time::timeout(Duration::from_secs(10), router.dispatch(cmd, submit_req))
        .await
        .expect("missing OpenCode binary must fail promptly")
        .expect_err("missing OpenCode binary must fail prompt submission");
    assert!(!err.to_string().is_empty());
    let tasks = router
        .runtime_state()
        .owned
        .durable_state_store
        .agent_tasks(Some(session.id()), Some(agent.id()))
        .unwrap();
    assert!(
        tasks.is_empty(),
        "failed pre-start preparation must withdraw its admitted agent task (A02): {tasks:?}"
    );
}

#[test]
fn row2058_preparing_prompt_start_handoff_is_atomic() {
    let store = crate::provider::ProviderProcessServiceStore::new(
        crate::provider::ProviderProcessService::new(),
    );
    let mut guard = store.begin_preparing_prompt_start("room-1", "agent-1");
    let id = store
        .preparing_prompt_start_id("room-1", "agent-1")
        .expect("active preparation id");
    assert!(store.stop_preparing_prompt_start(
        "room-1",
        "agent-1",
        id,
        crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
    ));
    assert!(guard.cancellation().is_cancelled());
    assert_eq!(
        guard.finish_and_take_stopped_by(),
        Some(crate::durable_state::agent_lifecycle::CancelInitiator::Owner)
    );
    assert!(store
        .preparing_prompt_start_id("room-1", "agent-1")
        .is_none());

    // Once finish_and_take_stopped_by completes without Stop, a late Stop sees false so the
    // caller falls through to the newly registered Starting run.
    let mut second = store.begin_preparing_prompt_start("room-1", "agent-1");
    let second_id = store
        .preparing_prompt_start_id("room-1", "agent-1")
        .expect("second active preparation id");
    assert_eq!(second.finish_and_take_stopped_by(), None);
    assert!(!store.stop_preparing_prompt_start(
        "room-1",
        "agent-1",
        second_id,
        crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
    ));
}

/// Row 2784 (1): when saving the old run's history hangs after a settings change, the new start
/// hits its time limit, ends the turn with a plain sentence, cancels the late preparation so
/// releasing the hold sends nothing to the provider, and lets Resume send the message once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2784_old_run_history_flush_timeout_ends_turn_and_resume_sends_once() {
    use crate::durable_state::agent_lifecycle::ExecutionState;
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let room = Room::with_config(1, config);
    let agent = room.agents[0].as_str();

    room.submit(agent, "first turn", false)
        .await
        .unwrap()
        .unwrap();
    let old_run = room
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&room.session, agent)
        .expect("initial run exists");
    room.runtime
        .settle_owned_provider_prompt(&room.session, old_run.id(), true, false, true)
        .await
        .unwrap();
    assert_eq!(room.active(agent), None);
    assert_eq!(room.run_states(agent), [ProviderRunState::Running]);

    // Mark the idle run stale as a settings/account change would, then hold a pending history write
    // on that old run beyond the pre-start flush limit.
    {
        let mut agents = room.runtime.owned.agent_store.write();
        let mut updated = agents.get_agent(agent).unwrap();
        updated.set_model(Some("row2784-updated-model".into()));
        agents.restore_agent(updated);
    }
    room.runtime
        .owned
        .provider_store
        .mark_run_settings_stale(old_run.id())
        .unwrap();
    let probe = room
        .runtime
        .observe_provider_history_write_for_test(old_run.id());
    struct ReleaseWrite(Arc<tokio::sync::Notify>);
    impl Drop for ReleaseWrite {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let _release_guard = ReleaseWrite(Arc::clone(&probe.resume));
    room.runtime
        .apply_owned_structured_output_batch(
            &room.session,
            old_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("row2784-held-history".into()),
                    bytes: b"still saving".to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(PROMPT_ANSWER, probe.reached.notified())
        .await
        .expect("old run history write must reach hold probe");

    let timeout_guard =
        crate::runtime::state::prompt_dispatch::override_pre_start_history_flush_timeout_for_test(
            Duration::from_millis(120),
        );
    let submitted = tokio::time::timeout(
        PROMPT_ANSWER,
        room.submit(agent, "after settings change", false),
    )
    .await
    .expect("timed-out pre-start history flush must not hang Working")
    .unwrap()
    .expect("timed-out pre-start settles as an ended resumable turn");
    drop(timeout_guard);

    assert!(
        submitted.dispatch.is_none(),
        "timed-out start must not produce a provider dispatch"
    );
    let PromptSubmissionOutcome::Started { prompt } = &submitted.outcome else {
        panic!("expected settled turn outcome, got {:?}", submitted.outcome);
    };
    assert_eq!(
        settled_as(&room.runtime, &room.session, agent, prompt.id()).await,
        "failed"
    );
    assert_eq!(room.active(agent), None);
    assert!(
        !room.runtime.prompt_start_is_prepared(&room.session, agent),
        "preparation mark must clear when the pre-start times out"
    );
    let task = room
        .runtime
        .owned
        .durable_state_store
        .agent_task(prompt.id())
        .unwrap()
        .expect("timed-out pre-start keeps its resumable blocked task");
    assert_eq!(task.state, ExecutionState::Blocked);
    assert_eq!(
        task.reason,
        crate::runtime::state::prompt_dispatch::PRE_START_HISTORY_FLUSH_TIMEOUT_REASON
    );

    // Releasing the hold afterwards must not retire the old run or send anything to the provider.
    probe.resume.notify_one();
    room.runtime
        .flush_provider_history(old_run.id())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(room.active(agent), None);
    assert!(room.queued(agent).is_empty());
    assert_eq!(
        room.run_states(agent),
        [ProviderRunState::Running],
        "releasing the hold after timeout must not run late preparation"
    );

    // Resume sends the message out exactly once on a fresh run.
    let agent_instance = room.runtime.owned.agent_store.get_agent(agent).unwrap();
    room.runtime
        .resolve_blocked_task_command(
            &agent_instance,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap();
    until("resumed message becomes active", || {
        room.active(agent).is_some()
    })
    .await;
    assert!(room.queued(agent).is_empty(), "Resume must send once");
    assert_eq!(
        room.run_states(agent),
        [ProviderRunState::Ended, ProviderRunState::Running]
    );
    let session = room
        .runtime
        .owned
        .session_store
        .get_session(&room.session)
        .unwrap();
    let resumed_prompt = room
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, agent)
        .expect("resumed prompt active");
    let recovery = room
        .runtime
        .owned
        .agent_task_context_hint(&room.session, agent, resumed_prompt.id())
        .unwrap()
        .expect("resumed turn carries original message recovery");
    assert!(
        recovery.contains("after settings change"),
        "resumed turn must carry original message: {recovery}"
    );
}

/// Row 2784 (2): when the kernel's app lock is held beyond the pre-start limit, the turn ends with
/// a plain sentence, releasing the app lock afterwards delivers nothing to the provider, and
/// Resume sends the message exactly once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2784_app_lock_timeout_ends_turn_and_resume_sends_once() {
    use crate::durable_state::agent_lifecycle::ExecutionState;
    let workspace = crate::test_support::TestWorktree::new("row2784-app-lock-timeout");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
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
            "row2784-app-lock-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();

    let timeout_guard =
        crate::runtime::state::prompt_dispatch::override_pre_start_app_lock_timeout_for_test(
            Duration::from_millis(120),
        );
    let held_app_lock = app.lock().await;
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session_id.clone(),
        prompt: crate::session::PromptQueueItem::new(
            "row2784-app-lock-prompt",
            &attachment_id,
            &agent_id,
            "while app lock held",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let submitted = tokio::time::timeout(PROMPT_ANSWER, runtime.submit_prepared_prompt(prepared))
        .await
        .expect("app lock hold beyond limit must end the start without waiting for release")
        .expect("timed-out app lock start settles as an ended resumable turn");
    drop(timeout_guard);

    assert!(
        submitted.dispatch.is_none(),
        "timed-out start must not produce a provider dispatch"
    );
    let PromptSubmissionOutcome::Started { prompt } = &submitted.outcome else {
        panic!("expected settled turn outcome, got {:?}", submitted.outcome);
    };
    assert_eq!(
        settled_as(&runtime, &session_id, &agent_id, prompt.id()).await,
        "failed"
    );
    assert!(
        !runtime.prompt_start_is_prepared(&session_id, &agent_id),
        "preparation mark must clear when the pre-start times out"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_task(prompt.id())
        .unwrap()
        .expect("timed-out pre-start keeps its resumable blocked task");
    assert_eq!(task.state, ExecutionState::Blocked);
    assert_eq!(
        task.reason,
        crate::runtime::state::prompt_dispatch::PRE_START_APP_LOCK_TIMEOUT_REASON
    );

    // Releasing the app lock afterwards must deliver nothing to any provider.
    drop(held_app_lock);
    tokio::time::sleep(Duration::from_millis(100)).await;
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
    assert!(runtime
        .owned
        .prompt_state_owner
        .state_parts(&snapshot, &agent_id)
        .1
        .is_empty());
    assert!(
        runtime
            .owned
            .provider_store
            .list_runs()
            .into_iter()
            .all(|run| run.agent_instance_id() != Some(agent_id.as_str())),
        "releasing the app lock after timeout must not launch a provider run"
    );

    // Resume sends the message out exactly once.
    let agent_instance = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    runtime
        .resolve_blocked_task_command(
            &agent_instance,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap();
    until("resumed message becomes active", || {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_some()
    })
    .await;
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(queued.is_empty(), "Resume must send once");
    let resumed_prompt = active.expect("resumed prompt active");
    let recovery = runtime
        .owned
        .agent_task_context_hint(&session_id, &agent_id, resumed_prompt.id())
        .unwrap()
        .expect("resumed turn carries original message recovery");
    assert!(
        recovery.contains("while app lock held"),
        "resumed turn must carry original message: {recovery}"
    );
}

/// Row 2784 (3): when a queued message hits the app lock timeout while waiting to promote, it stays
/// queued, tells the person once in plain words that it is still waiting (never "ended the start"
/// or "Use Resume"), and starts by itself once the app lock clears.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2784_queued_prompt_app_lock_timeout_notices_once_and_runs_after_release() {
    let workspace = crate::test_support::TestWorktree::new("row2784-queued-app-lock-timeout");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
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
            "row2784-queued-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();

    let queued_submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "row2784-queued-prompt",
                &attachment_id,
                &agent_id,
                "queued while app lock held",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: true,
            refresh_projection: true,
        })
        .await
        .unwrap();
    assert!(matches!(
        queued_submission.outcome,
        PromptSubmissionOutcome::Queued { .. }
    ));

    let notices = || {
        let (events, _) = runtime
            .owned
            .operational_history_store
            .load_newest_agent_events(&session_id, &agent_id, 16 * 1024 * 1024)
            .unwrap();
        events
            .into_iter()
            .filter(|event| event.kind == crate::history::HistoryEventKind::Notice)
            .filter_map(|event| event.content)
            .collect::<Vec<_>>()
    };
    let notices_before = notices().len();

    let timeout_guard =
        crate::runtime::state::prompt_dispatch::override_pre_start_app_lock_timeout_for_test(
            Duration::from_millis(120),
        );
    let held_app_lock = app.lock().await;

    for _ in 0..2 {
        let promoted = tokio::time::timeout(
            PROMPT_ANSWER,
            runtime.advance_project_queued_prompt_after_settlement(&session_id, &agent_id),
        )
        .await
        .expect("queued prompt app lock wait must end promptly at the limit");
        assert!(
            promoted.is_none(),
            "queued prompt must not start while app lock is held"
        );
    }

    let snapshot = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&snapshot, &agent_id);
    assert!(active.is_none(), "no active turn while waiting");
    assert_eq!(queued.len(), 1, "message stays queued");

    until("queued wait notice is recorded", || {
        notices().len() > notices_before
    })
    .await;
    let recorded = notices()[notices_before..].to_vec();
    assert_eq!(
        recorded,
        vec![
            crate::runtime::state::prompt_dispatch::PRE_START_QUEUED_APP_LOCK_TIMEOUT_NOTICE
                .to_string()
        ],
        "queued timeout must tell the person once without claiming the start ended: {recorded:?}"
    );
    assert!(
        recorded
            .iter()
            .all(|text| !text.contains("ended the start") && !text.contains("Use Resume")),
        "queued notice must not tell the person to use Resume: {recorded:?}"
    );

    drop(held_app_lock);
    until(
        "queued prompt starts by itself once app lock clears",
        || {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap();
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_some()
        },
    )
    .await;
    drop(timeout_guard);

    let snapshot = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&snapshot, &agent_id);
    assert!(queued.is_empty(), "queued message ran once");
    assert_eq!(
        active.as_ref().map(|prompt| prompt.prompt()),
        Some("queued while app lock held")
    );
}

/// Row 2784 (4): when an inbox wake hits the app lock timeout before starting, the inbox event
/// returns to pending with its start failure recorded for automatic retry instead of staying in
/// `submitting` or raising a human-blocked `Resume` task.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2784_inbox_wake_app_lock_timeout_returns_pending_for_retry() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, InboxEvent, Operation, Outcome};
    let workspace = crate::test_support::TestWorktree::new("row2784-inbox-app-lock-timeout");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request().with_agent_defaults(
            crate::session::SessionAgentDefaults {
                provider: "dev-stub".into(),
                ..Default::default()
            },
        ))
        .unwrap();
    let child = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(crate::agent::CreateAgentRequest::new(
            session.id(),
            "dev-stub",
        ))
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::for_user(
            session.id(),
            "row2784-inbox-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
            session.owner_user_id(),
        ))
        .unwrap();
    app.prompt_owner_submit_prepared_prompt(
        session.id(),
        crate::session::PromptQueueItem::new(
            "row2784-parent-turn",
            attachment.id(),
            parent.id(),
            "parent work",
            crate::session::PromptStatus::Queued,
        ),
        false,
    )
    .unwrap();
    let session_id = session.id().to_string();
    let owner_id = session.owner_user_id().to_string();
    let parent_id = parent.id().to_string();
    let child_id = child.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: owner_id,
            room: session_id.clone(),
            agent: parent_id.clone(),
            prompt: "row2784-parent-turn".into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    let send_urgent = |key: &str| {
        let Outcome::Event(event) = runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Send {
                task: "row2784-parent-turn".into(),
                prompt: "row2784-parent-turn".into(),
                event: InboxEvent {
                    sequence: 0,
                    room_id: session_id.clone(),
                    agent_id: child_id.clone(),
                    source_id: parent_id.clone(),
                    occurrence_id: key.into(),
                    kind: "message".into(),
                    payload: serde_json::json!({"message": key}),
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
            panic!("expected inbox event");
        };
        event
    };

    let first = send_urgent("wake-while-app-lock-held");
    let timeout_guard =
        crate::runtime::state::prompt_dispatch::override_pre_start_app_lock_timeout_for_test(
            Duration::from_millis(120),
        );
    let held_app_lock = app.lock().await;
    let error = tokio::time::timeout(
        PROMPT_ANSWER,
        runtime.deliver_agent_inbox(&session_id, &child_id),
    )
    .await
    .expect("inbox delivery app lock timeout must end promptly")
    .expect_err("inbox delivery must fail back for automatic retry instead of settling as Resume");
    assert!(
        matches!(
            error,
            DaemonError::LocalTransport {
                operation: crate::runtime::state::prompt_dispatch::PRE_START_APP_LOCK_TIMEOUT_OP,
                ..
            }
        ),
        "expected pre-start app lock timeout error, got {error:?}"
    );
    assert!(
        !error.to_string().contains("Use Resume"),
        "inbox retry error must not tell anyone to use Resume: {error}"
    );

    let stored = runtime
        .owned
        .durable_state_store
        .agent_inbox(&session_id, &child_id, 0)
        .unwrap()
        .into_iter()
        .find(|row| row.sequence == first.sequence)
        .expect("inbox row must remain stored");
    assert_eq!(
        stored.state, "pending",
        "timed-out inbox wake must return to pending instead of sticking in submitting"
    );
    assert!(
        runtime
            .owned
            .durable_state_store
            .agent_start_failure(first.sequence)
            .unwrap()
            .is_some(),
        "timed-out inbox wake must record a start failure for automatic backoff retry"
    );
    let tasks = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&session_id), Some(&child_id))
        .unwrap();
    assert!(
        tasks
            .iter()
            .all(|task| task.state != ExecutionState::Blocked),
        "timed-out inbox wake must not leave a human-blocked task: {tasks:?}"
    );

    drop(held_app_lock);
    drop(timeout_guard);
    let next = send_urgent("wake-after-app-lock-released");
    runtime
        .deliver_agent_inbox(&session_id, &child_id)
        .await
        .expect("inbox delivery succeeds once app lock clears");
    let delivered = runtime
        .owned
        .durable_state_store
        .agent_inbox(&session_id, &child_id, 0)
        .unwrap()
        .into_iter()
        .find(|row| row.sequence == next.sequence)
        .expect("next inbox row must exist");
    assert_eq!(delivered.state, "acknowledged");
}

/// Row 2784 (5): account-refresh catalog invalidation runs synchronously when the app lock is free
/// so the start sees the fresh model list, and falls back to the background if the lock stays held
/// past the pre-start limit so the start still proceeds and clears the cache once the lock frees.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2784_catalog_cache_invalidation_waits_when_free_and_defers_when_held() {
    let config = crate::config::DaemonConfig::for_tests();
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let sample_catalog = || crate::provider::OpenCodeProviderCatalog {
        all: vec![crate::provider::OpenCodeProviderInfo {
            id: "codex".to_string(),
            name: "Codex".to_string(),
            remote_machine_aliases: Vec::new(),
            models: std::collections::BTreeMap::from([(
                "gpt-5".to_string(),
                crate::provider::OpenCodeProviderModel {
                    id: "gpt-5".to_string(),
                    name: "GPT-5".to_string(),
                    status: "available".to_string(),
                    aliases: Vec::new(),
                    limit: None,
                    variants: std::collections::BTreeMap::new(),
                    service_tiers: Vec::new(),
                    default_service_tier: None,
                },
            )]),
        }],
        default: std::collections::BTreeMap::from([("codex".to_string(), "gpt-5".to_string())]),
        connected: vec!["codex".to_string()],
    };

    // Normal case (lock free): cache is invalidated before the call returns.
    app.lock().await.cache_provider_catalog(sample_catalog());
    assert!(app.lock().await.cached_provider_catalog().is_some());
    runtime
        .invalidate_provider_catalog_cache_best_effort()
        .await;
    assert!(
        app.lock().await.cached_provider_catalog().is_none(),
        "free app lock must invalidate catalog cache before prompt start continues"
    );

    // Held app lock: returns promptly after the limit so the start proceeds, and clears later.
    app.lock().await.cache_provider_catalog(sample_catalog());
    let timeout_guard =
        crate::runtime::state::prompt_dispatch::override_pre_start_app_lock_timeout_for_test(
            Duration::from_millis(120),
        );
    let held_app_lock = app.lock().await;
    tokio::time::timeout(
        PROMPT_ANSWER,
        runtime.invalidate_provider_catalog_cache_best_effort(),
    )
    .await
    .expect("held app lock must defer catalog invalidation instead of blocking prompt start");
    assert!(
        held_app_lock.cached_provider_catalog().is_some(),
        "cache stays intact while app lock is still held"
    );
    drop(held_app_lock);
    drop(timeout_guard);

    let deadline = std::time::Instant::now() + PROMPT_ANSWER;
    loop {
        if app.lock().await.cached_provider_catalog().is_none() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "background invalidation must clear catalog cache once app lock clears"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Row 2784 live-try regression (Extra Case a): when `operational.db` is stalled beyond the
/// pre-start flush limit, `prompt.submit` must still return promptly at the timeout (without
/// blocking on operational history writes), history writes must commit once the disk clears,
/// and pressing Resume must send the user's exact original words and attached files whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2784_stalled_history_disk_submit_returns_at_timeout_and_resume_keeps_words_and_attachments(
) {
    use crate::durable_state::agent_lifecycle::ExecutionState;

    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let room = Room::with_config(1, config);
    let agent = &room.agents[0];

    let initial = room
        .submit(agent, "warm up", false)
        .await
        .unwrap()
        .expect("initial turn starts");
    assert!(matches!(
        initial.outcome,
        PromptSubmissionOutcome::Started { .. }
    ));
    let old_run = room
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&room.session, agent)
        .expect("initial run exists");
    room.runtime
        .settle_owned_provider_prompt(&room.session, old_run.id(), true, false, true)
        .await
        .unwrap();

    {
        let mut agents = room.runtime.owned.agent_store.write();
        let mut updated = agents.get_agent(agent).unwrap();
        updated.set_model(Some("row2784-updated-model".into()));
        agents.restore_agent(updated);
    }
    room.runtime
        .owned
        .provider_store
        .mark_run_settings_stale(old_run.id())
        .unwrap();

    let probe = room
        .runtime
        .observe_provider_history_write_for_test(old_run.id());
    struct ReleaseWrite(Arc<tokio::sync::Notify>);
    impl Drop for ReleaseWrite {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let _release_probe = ReleaseWrite(Arc::clone(&probe.resume));
    room.runtime
        .apply_owned_structured_output_batch(
            &room.session,
            old_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("row2784-stalled-disk".into()),
                    bytes: b"still saving".to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(PROMPT_ANSWER, probe.reached.notified())
        .await
        .expect("old run history write must reach hold probe");

    // Simulate `operational.db` stalled (as under `dmsetup suspend`): hold the transcript history
    // append lock on a background thread while the pre-start timeout fires and settles.
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    struct ReleaseHistoryGuard {
        tx: Option<std::sync::mpsc::Sender<()>>,
        handle: Option<std::thread::JoinHandle<()>>,
    }
    impl ReleaseHistoryGuard {
        fn release(&mut self) {
            if let Some(tx) = self.tx.take() {
                let _ = tx.send(());
            }
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }
    impl Drop for ReleaseHistoryGuard {
        fn drop(&mut self) {
            self.release();
        }
    }
    let owned_for_hold = room.runtime.owned.clone();
    let hold_thread = std::thread::spawn(move || {
        let _guard = owned_for_hold.transcript_history_append_guard();
        let _ = held_tx.send(());
        let _ = release_rx.recv_timeout(Duration::from_secs(6));
    });
    held_rx
        .recv_timeout(PROMPT_ANSWER)
        .expect("history append lock acquired");
    let mut history_hold = ReleaseHistoryGuard {
        tx: Some(release_tx),
        handle: Some(hold_thread),
    };

    let attachment = crate::session::PromptAttachment::new(
        "file:///tmp/r2784-sample.txt",
        "text/plain",
        Some("r2784-sample.txt".to_string()),
    )
    .with_contents_base64(
        "UjI3ODRfQVRUQUNIRURfRklMRV9XSE9MRV9MSU5FMQpSMjc4NF9BVFRBQ0hFRF9GSUxFX1dIT0xFX0xJTkUyCg==",
    );
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: room.session.clone(),
        prompt: crate::session::PromptQueueItem::new(
            "row2784-case-a-prompt",
            &room.attachment,
            agent,
            "R2784_CASE_A_WORDS_VIOLET_ORCHARD_42",
            crate::session::PromptStatus::Queued,
        )
        .with_attachments(vec![attachment.clone()]),
        force_queue: false,
        refresh_projection: true,
    };

    let timeout_guard =
        crate::runtime::state::prompt_dispatch::override_pre_start_history_flush_timeout_for_test(
            Duration::from_millis(120),
        );
    let submitted = tokio::time::timeout(
        Duration::from_secs(2),
        room.runtime.submit_prepared_prompt(prepared),
    )
    .await
    .expect("timed-out pre-start must return promptly even while operational.db writes are stalled")
    .expect("timed-out pre-start settles as an ended resumable turn");
    drop(timeout_guard);

    assert!(submitted.dispatch.is_none());
    let PromptSubmissionOutcome::Started { prompt } = &submitted.outcome else {
        panic!("expected settled turn outcome, got {:?}", submitted.outcome);
    };
    assert_eq!(room.active(agent), None);
    let task = room
        .runtime
        .owned
        .durable_state_store
        .agent_task(prompt.id())
        .unwrap()
        .expect("timed-out pre-start keeps its resumable blocked task");
    assert_eq!(task.state, ExecutionState::Blocked);

    // Unfreeze history disk and old run write; nothing should send unsolicited, and deferred
    // history writes for the failed turn must commit cleanly.
    history_hold.release();
    probe.resume.notify_one();
    room.runtime
        .flush_provider_history(old_run.id())
        .await
        .unwrap();
    until(
        "deferred failed settlement commits to operational history",
        || {
            room.runtime
                .owned
                .operational_history_store
                .load_prompt_settlement_event(&room.session, agent, prompt.id())
                .ok()
                .flatten()
                .is_some()
        },
    )
    .await;
    assert_eq!(
        settled_as(&room.runtime, &room.session, agent, prompt.id()).await,
        "failed"
    );
    assert_eq!(room.active(agent), None);
    assert!(room.queued(agent).is_empty());

    // Pressing Resume must send the user's original message words AND attached file whole, once.
    let agent_instance = room.runtime.owned.agent_store.get_agent(agent).unwrap();
    room.runtime
        .resolve_blocked_task_command(
            &agent_instance,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap();
    until("resumed prompt becomes active", || {
        room.active(agent).is_some()
    })
    .await;
    let session = room
        .runtime
        .owned
        .session_store
        .get_session(&room.session)
        .unwrap();
    let resumed_prompt = room
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, agent)
        .expect("resumed prompt active");
    assert!(
        resumed_prompt
            .prompt()
            .contains("R2784_CASE_A_WORDS_VIOLET_ORCHARD_42"),
        "Resume must send original user message words, got: {:?}",
        resumed_prompt.prompt()
    );
    assert_eq!(
        resumed_prompt.attachments(),
        std::slice::from_ref(&attachment),
        "Resume must preserve attached files whole"
    );
    assert!(room.queued(agent).is_empty(), "Resume must send once");
}

/// Row 2784 live-try regression (Extra Case b): a queued prompt hitting a stalled history disk
/// must not block inside its wait notice, and must start once by itself once the disk clears.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2784_stalled_history_disk_queued_prompt_notice_does_not_block_retry() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let room = Room::with_config(1, config);
    let agent = &room.agents[0];

    room.submit(agent, "warm up", false)
        .await
        .unwrap()
        .expect("initial turn starts");
    let old_run = room
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&room.session, agent)
        .expect("initial run exists");
    room.runtime
        .settle_owned_provider_prompt(&room.session, old_run.id(), true, false, true)
        .await
        .unwrap();

    {
        let mut agents = room.runtime.owned.agent_store.write();
        let mut updated = agents.get_agent(agent).unwrap();
        updated.set_model(Some("row2784-queued-updated-model".into()));
        agents.restore_agent(updated);
    }
    room.runtime
        .owned
        .provider_store
        .mark_run_settings_stale(old_run.id())
        .unwrap();

    let probe = room
        .runtime
        .observe_provider_history_write_for_test(old_run.id());
    struct ReleaseWrite(Arc<tokio::sync::Notify>);
    impl Drop for ReleaseWrite {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let _release_probe = ReleaseWrite(Arc::clone(&probe.resume));
    room.runtime
        .apply_owned_structured_output_batch(
            &room.session,
            old_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("row2784-queued-stalled-disk".into()),
                    bytes: b"still saving".to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(PROMPT_ANSWER, probe.reached.notified())
        .await
        .expect("old run history write must reach hold probe");

    room.submit(agent, "R2784_CASE_B_QUEUED_PROMPT", true)
        .await
        .unwrap()
        .expect("prompt queues");
    assert_eq!(room.queued(agent).len(), 1);

    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let owned_for_hold = room.runtime.owned.clone();
    let hold_thread = std::thread::spawn(move || {
        let _guard = owned_for_hold.transcript_history_append_guard();
        let _ = held_tx.send(());
        let _ = release_rx.recv_timeout(Duration::from_secs(6));
    });
    held_rx
        .recv_timeout(PROMPT_ANSWER)
        .expect("history append lock acquired");

    let timeout_guard =
        crate::runtime::state::prompt_dispatch::override_pre_start_history_flush_timeout_for_test(
            Duration::from_millis(120),
        );
    let promoted = tokio::time::timeout(
        Duration::from_secs(2),
        room.runtime
            .advance_project_queued_prompt_after_settlement(&room.session, agent),
    )
    .await;
    drop(timeout_guard);
    let _ = release_tx.send(());
    let _ = hold_thread.join();

    assert!(
        promoted.is_ok(),
        "queued prompt timeout notice must not hang while operational.db writes are stalled"
    );
    assert!(promoted.unwrap().is_none());

    // Once the disk hold clears, the scheduled retry promotes and starts the queued prompt once.
    probe.resume.notify_one();
    room.runtime
        .flush_provider_history(old_run.id())
        .await
        .unwrap();
    until("queued prompt starts by itself once hold clears", || {
        room.active(agent).is_some()
    })
    .await;
    assert!(room.queued(agent).is_empty(), "queued prompt runs once");
}

/// Row 2784: once a pre-start-timeout task has been resumed and reached a provider, a later block
/// at a higher `blocked_revision` must resume with normal continuation text rather than re-sending
/// the stale original prompt words and attachments from the earlier pre-start timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2784_resume_after_later_block_revision_does_not_resend_stale_unsent_prompt() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let room = Room::with_config(1, config);
    let agent = &room.agents[0];

    room.submit(agent, "warm up", false)
        .await
        .unwrap()
        .expect("initial turn starts");
    let old_run = room
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&room.session, agent)
        .expect("initial run exists");
    room.runtime
        .settle_owned_provider_prompt(&room.session, old_run.id(), true, false, true)
        .await
        .unwrap();

    {
        let mut agents = room.runtime.owned.agent_store.write();
        let mut updated = agents.get_agent(agent).unwrap();
        updated.set_model(Some("row2784-revision-updated-model".into()));
        agents.restore_agent(updated);
    }
    room.runtime
        .owned
        .provider_store
        .mark_run_settings_stale(old_run.id())
        .unwrap();

    let probe = room
        .runtime
        .observe_provider_history_write_for_test(old_run.id());
    struct ReleaseWrite(Arc<tokio::sync::Notify>);
    impl Drop for ReleaseWrite {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let _release_probe = ReleaseWrite(Arc::clone(&probe.resume));
    room.runtime
        .apply_owned_structured_output_batch(
            &room.session,
            old_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("row2784-revision-hold".into()),
                    bytes: b"still saving".to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(PROMPT_ANSWER, probe.reached.notified())
        .await
        .expect("old run history write must reach hold probe");

    let attachment = crate::session::PromptAttachment::new(
        "file:///tmp/r2784-revision.txt",
        "text/plain",
        Some("r2784-revision.txt".to_string()),
    )
    .with_contents_base64("UjI3ODRfT05DRV9PTkxZCg==");
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: room.session.clone(),
        prompt: crate::session::PromptQueueItem::new(
            "row2784-revision-prompt",
            &room.attachment,
            agent,
            "R2784_ORIGINAL_WORDS_SEND_ONCE_ONLY",
            crate::session::PromptStatus::Queued,
        )
        .with_attachments(vec![attachment.clone()]),
        force_queue: false,
        refresh_projection: true,
    };

    let timeout_guard =
        crate::runtime::state::prompt_dispatch::override_pre_start_history_flush_timeout_for_test(
            Duration::from_millis(120),
        );
    let submitted = tokio::time::timeout(
        Duration::from_secs(2),
        room.runtime.submit_prepared_prompt(prepared),
    )
    .await
    .expect("timed-out pre-start returns")
    .expect("timed-out pre-start settles as blocked task");
    drop(timeout_guard);
    let PromptSubmissionOutcome::Started { prompt } = &submitted.outcome else {
        panic!("expected settled turn outcome, got {:?}", submitted.outcome);
    };

    // Clear the hold and Resume once: the original prompt words and attachment are delivered.
    probe.resume.notify_one();
    room.runtime
        .flush_provider_history(old_run.id())
        .await
        .unwrap();
    let agent_instance = room.runtime.owned.agent_store.get_agent(agent).unwrap();
    room.runtime
        .resolve_blocked_task_command(
            &agent_instance,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap();
    until("first resumed turn becomes active", || {
        room.active(agent).is_some()
    })
    .await;
    let first_resumed = {
        let session = room
            .runtime
            .owned
            .session_store
            .get_session(&room.session)
            .unwrap();
        room.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .expect("first resumed prompt active")
    };
    assert!(
        first_resumed
            .prompt()
            .contains("R2784_ORIGINAL_WORDS_SEND_ONCE_ONLY"),
        "first Resume must deliver original words: {:?}",
        first_resumed.prompt()
    );
    assert_eq!(
        first_resumed.attachments(),
        std::slice::from_ref(&attachment),
        "first Resume must deliver original attachment"
    );

    // The resumed turn ran on the provider and then blocked again at blocked_revision = 2
    // (for example via `chariox.events.blocked`) before the provider turn ended.
    let task_before_second_block = room
        .runtime
        .owned
        .durable_state_store
        .agent_task(prompt.id())
        .unwrap()
        .expect("task still exists");
    room.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Block {
            task: task_before_second_block.task_id.clone(),
            prompt: task_before_second_block.prompt_id.clone(),
            reason: "later block after provider ran".into(),
        })
        .unwrap();
    let active_run = room
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&room.session, agent)
        .expect("resumed run exists");
    room.runtime
        .settle_owned_provider_prompt(&room.session, active_run.id(), true, false, true)
        .await
        .unwrap();
    assert_eq!(
        room.active(agent),
        None,
        "first resumed turn must finish before the second Resume"
    );
    let reblocked = room
        .runtime
        .owned
        .durable_state_store
        .agent_task(prompt.id())
        .unwrap()
        .expect("reblocked task exists");
    assert_eq!(reblocked.state, ExecutionState::Blocked);
    assert!(
        reblocked.blocked_revision > task_before_second_block.blocked_revision,
        "second block must advance blocked_revision"
    );
    assert!(
        room.runtime
            .owned
            .durable_state_store
            .unsent_task_prompt(&reblocked.task_id, reblocked.blocked_revision)
            .unwrap()
            .is_none(),
        "stale unsent prompt from earlier revision must not match new blocked_revision"
    );

    // Pressing Resume at the later blocked_revision must NOT re-send the stale original prompt
    // words or attachment from blocked_revision = 1.
    room.runtime
        .resolve_blocked_task_command(
            &agent_instance,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap();
    until("second resumed turn becomes active", || {
        room.active(agent).is_some()
    })
    .await;
    let second_resumed = {
        let session = room
            .runtime
            .owned
            .session_store
            .get_session(&room.session)
            .unwrap();
        room.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .expect("second resumed prompt active")
    };
    assert_ne!(
        second_resumed.id(),
        first_resumed.id(),
        "second Resume must dispatch a new continuation turn"
    );
    assert!(
        second_resumed
            .prompt()
            .contains("later block after provider ran"),
        "later Resume must use task_resume_text, got: {:?}",
        second_resumed.prompt()
    );
    assert!(
        !second_resumed
            .prompt()
            .contains("R2784_ORIGINAL_WORDS_SEND_ONCE_ONLY"),
        "later Resume must not re-send stale original user words: {:?}",
        second_resumed.prompt()
    );
    assert!(
        second_resumed.attachments().is_empty(),
        "later Resume must not re-send stale attachments: {:?}",
        second_resumed.attachments()
    );
}

/// Row 2784: if a goal task's first Resume hits a second pre-start timeout, `agent_unsent_prompts`
/// carries forward the clean original prompt text and attachments without saving appended
/// `goal_continuation_context` back into the stored unsent prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2784_repeat_pre_start_timeout_keeps_clean_unsent_prompt_without_doubling_goal_context()
{
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, UnsentTaskPrompt};
    let workspace = crate::test_support::TestWorktree::new("row2784-repeat-goal");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request().with_agent_defaults(
            crate::session::SessionAgentDefaults {
                provider: "dev-stub".into(),
                ..Default::default()
            },
        ))
        .unwrap();
    let attachment_rec = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row2784-repeat-goal",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment_rec.id().to_string();

    let attachment = crate::session::PromptAttachment::new(
        "file:///tmp/r2784-repeat-goal.txt",
        "text/plain",
        Some("r2784-repeat-goal.txt".to_string()),
    )
    .with_contents_base64("UjI3ODRfR09BTF9DT05URU5UCg==");
    let original_text = "R2784_REPEAT_GOAL_ORIGINAL_WORDS";
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session_id.clone(),
        prompt: crate::session::PromptQueueItem::new(
            "row2784-repeat-goal-prompt",
            &attachment_id,
            &agent_id,
            format!("/goal {original_text}"),
            crate::session::PromptStatus::Queued,
        )
        .with_attachments(vec![attachment.clone()]),
        force_queue: false,
        refresh_projection: true,
    };
    let submitted = runtime
        .submit_prepared_prompt(prepared)
        .await
        .expect("initial goal prompt starts");
    let PromptSubmissionOutcome::Started { prompt } = &submitted.outcome else {
        panic!("expected started outcome, got {:?}", submitted.outcome);
    };
    let old_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("initial run exists");
    // Place the admitted goal task in Blocked with a clean unsent prompt at its current
    // blocked_revision, settle the active turn so the agent is idle, and mark the run stale
    // so Resume must start a fresh run.
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Block {
            task: prompt.id().to_string(),
            prompt: prompt.id().to_string(),
            reason: "pre-start timeout".into(),
        })
        .unwrap();
    runtime
        .settle_owned_provider_prompt(&session_id, old_run.id(), false, false, true)
        .await
        .unwrap();
    let first_task = runtime
        .owned
        .durable_state_store
        .agent_task(prompt.id())
        .unwrap()
        .expect("first blocked goal task exists");
    assert!(
        first_task.goal.is_some(),
        "goal must be admitted before repeat pre-start timeout"
    );
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::RecordUnsentTaskPrompt {
            task: first_task.task_id.clone(),
            blocked_revision: first_task.blocked_revision,
            prompt: UnsentTaskPrompt {
                text: original_text.to_string(),
                attachments: vec![attachment.clone()],
            },
        })
        .unwrap();
    {
        let mut agents = runtime.owned.agent_store.write();
        let mut updated = agents.get_agent(&agent_id).unwrap();
        updated.set_model(Some("row2784-repeat-goal-model".into()));
        agents.restore_agent(updated);
    }
    runtime
        .owned
        .provider_store
        .mark_run_settings_stale(old_run.id())
        .unwrap();

    // Hold old_run's provider history flush so Resume hits a second pre-start timeout
    // without holding `app.lock()` in the same task.
    let probe = runtime.observe_provider_history_write_for_test(old_run.id());
    struct ReleaseWrite(Arc<tokio::sync::Notify>);
    impl Drop for ReleaseWrite {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let _release_probe = ReleaseWrite(Arc::clone(&probe.resume));
    runtime
        .apply_owned_structured_output_batch(
            &session_id,
            old_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("row2784-repeat-goal-hold".into()),
                    bytes: b"still saving".to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(PROMPT_ANSWER, probe.reached.notified())
        .await
        .expect("old run history write must reach hold probe");

    let timeout_guard =
        crate::runtime::state::prompt_dispatch::override_pre_start_history_flush_timeout_for_test(
            Duration::from_millis(120),
        );
    let agent_instance = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    tokio::time::timeout(
        PROMPT_ANSWER,
        runtime.resolve_blocked_task_command(
            &agent_instance,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        ),
    )
    .await
    .expect("repeat pre-start timeout Resume must return promptly")
    .unwrap();
    drop(timeout_guard);

    let second_task = runtime
        .owned
        .durable_state_store
        .agent_task(prompt.id())
        .unwrap()
        .expect("second blocked task exists");
    assert_eq!(second_task.state, ExecutionState::Blocked);
    assert!(second_task.blocked_revision > first_task.blocked_revision);
    let stored = runtime
        .owned
        .durable_state_store
        .unsent_task_prompt(&second_task.task_id, second_task.blocked_revision)
        .unwrap()
        .expect("clean unsent prompt carried forward to second blocked_revision");
    assert_eq!(
        stored.text, original_text,
        "repeat pre-start timeout must keep clean original prompt text in agent_unsent_prompts"
    );
    assert!(
        !stored.text.contains("Continue the owner's original goal"),
        "repeat pre-start timeout must not save appended goal_continuation_context back into agent_unsent_prompts: {:?}",
        stored.text
    );
    assert_eq!(stored.attachments, vec![attachment.clone()]);

    // Clear the history hold and Resume: clean original words + attachment deliver once with a single goal block.
    probe.resume.notify_one();
    runtime.flush_provider_history(old_run.id()).await.unwrap();
    runtime
        .resolve_blocked_task_command(
            &agent_instance,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap();
    until("resumed goal turn becomes active", || {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_some()
    })
    .await;
    let delivered = {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("delivered goal prompt active")
    };
    assert!(
        delivered.prompt().contains(original_text),
        "delivered goal prompt must contain original words: {:?}",
        delivered.prompt()
    );
    assert_eq!(
        delivered
            .prompt()
            .matches("Continue the owner's original goal")
            .count(),
        1,
        "goal continuation context must appear once, not doubled: {:?}",
        delivered.prompt()
    );
    assert_eq!(delivered.attachments(), std::slice::from_ref(&attachment));
}

/// Row 2784 regression: a kernel-dispatched continuation turn (`prompt.id() != task.task_id`) on
/// a `/goal` task whose `blocked_revision` is still 0 (turn 1 succeeded cleanly, or native
/// approval reset `blocked_revision` to 0) must NOT be saved into `agent_unsent_prompts` when it
/// hits a pre-start timeout, and the subsequent Resume must not double `goal_continuation_context`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2784_goal_continuation_turn_with_zero_blocked_revision_does_not_save_unsent_prompt_or_double_goal_context(
) {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

    let workspace = crate::test_support::TestWorktree::new("row2784-cont-zero-rev");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request().with_agent_defaults(
            crate::session::SessionAgentDefaults {
                provider: "dev-stub".into(),
                ..Default::default()
            },
        ))
        .unwrap();
    let attachment_rec = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row2784-cont-zero-rev",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment_rec.id().to_string();

    let original_text = "R2784_CONT_ZERO_REV_GOAL";
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session_id.clone(),
        prompt: crate::session::PromptQueueItem::new(
            "row2784-cont-zero-rev-prompt",
            &attachment_id,
            &agent_id,
            format!("/goal {original_text}"),
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let submitted = runtime
        .submit_prepared_prompt(prepared)
        .await
        .expect("initial goal prompt starts");
    let PromptSubmissionOutcome::Started { prompt } = &submitted.outcome else {
        panic!("expected started outcome, got {:?}", submitted.outcome);
    };
    let old_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("initial run exists");
    // Settle turn 1 so the agent is idle, then answer a native approval on the /goal task
    // (`goals::native_approval::answer`), which puts it back in Working with blocked_revision == 0.
    runtime
        .settle_owned_provider_prompt(&session_id, old_run.id(), false, false, true)
        .await
        .unwrap();
    let blocked_after_t1 = runtime
        .owned
        .durable_state_store
        .agent_task(prompt.id())
        .unwrap()
        .expect("goal task exists after turn 1 settle");
    assert_eq!(blocked_after_t1.state, ExecutionState::Blocked);
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::AnswerGoalApproval {
            task: blocked_after_t1.task_id.clone(),
            prompt: blocked_after_t1.prompt_id.clone(),
            revision: blocked_after_t1.blocked_revision,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let crate::durable_state::agent_lifecycle::Outcome::Task(task) = runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::PrepareCatalogContinuation {
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: blocked_after_t1.prompt_id.clone(),
            run: old_run.id().to_string(),
            next_prompt: format!("task-catalog:{}", blocked_after_t1.prompt_id),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(task.state, ExecutionState::Working);
    assert_eq!(task.blocked_revision, 0);
    assert!(task.pending_prompt_id.is_some());
    assert!(task.goal.is_some());

    // Mark the run stale and hold its provider history flush so the continuation turn hits a
    // pre-start timeout while task.blocked_revision is still 0.
    {
        let mut agents = runtime.owned.agent_store.write();
        let mut updated = agents.get_agent(&agent_id).unwrap();
        updated.set_model(Some("row2784-cont-zero-rev-model".into()));
        agents.restore_agent(updated);
    }
    runtime
        .owned
        .provider_store
        .mark_run_settings_stale(old_run.id())
        .unwrap();

    let probe = runtime.observe_provider_history_write_for_test(old_run.id());
    struct ReleaseWrite(Arc<tokio::sync::Notify>);
    impl Drop for ReleaseWrite {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let _release_probe = ReleaseWrite(Arc::clone(&probe.resume));
    runtime
        .apply_owned_structured_output_batch(
            &session_id,
            old_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("row2784-cont-zero-rev-hold".into()),
                    bytes: b"still saving".to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(PROMPT_ANSWER, probe.reached.notified())
        .await
        .expect("old run history write must reach hold probe");

    let mut cont_text = runtime.owned.task_correction_text(&task).unwrap();
    if let Some(goal) = runtime.owned.goal_continuation_context(&task).unwrap() {
        cont_text.push('\n');
        cont_text.push_str(&goal);
    }
    let timeout_guard =
        crate::runtime::state::prompt_dispatch::override_pre_start_history_flush_timeout_for_test(
            Duration::from_millis(120),
        );
    tokio::time::timeout(
        PROMPT_ANSWER,
        runtime.dispatch_task_continuation(&task, &attachment_id, cont_text),
    )
    .await
    .expect("continuation turn pre-start timeout must return promptly")
    .unwrap();
    drop(timeout_guard);

    let blocked = runtime
        .owned
        .durable_state_store
        .agent_task(&task.task_id)
        .unwrap()
        .expect("blocked goal task exists");
    assert_eq!(blocked.state, ExecutionState::Blocked);
    assert!(blocked.blocked_revision > 0);
    assert_ne!(
        blocked.prompt_id, blocked.task_id,
        "continuation turn must have a distinct prompt_id from task_id"
    );
    assert!(
        runtime
            .owned
            .durable_state_store
            .unsent_task_prompt(&blocked.task_id, blocked.blocked_revision)
            .unwrap()
            .is_none(),
        "continuation turn with blocked_revision == 0 must not save continuation text into agent_unsent_prompts"
    );

    // Clear the history hold and Resume: goal continuation context must appear once, not doubled.
    probe.resume.notify_one();
    runtime.flush_provider_history(old_run.id()).await.unwrap();
    let agent_instance = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    runtime
        .resolve_blocked_task_command(
            &agent_instance,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap();
    until("resumed goal continuation becomes active", || {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_some()
    })
    .await;
    let delivered = {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("delivered resumed prompt active")
    };
    assert_eq!(
        delivered
            .prompt()
            .matches("Continue the owner's original goal")
            .count(),
        1,
        "goal continuation context must appear once, not doubled: {:?}",
        delivered.prompt()
    );
}

/// Row 2784 regression: after an initial pre-start timeout is successfully Resumed on a live
/// provider run, a later continuation turn (e.g. `task-catalog:...`) that hits a pre-start
/// timeout while `blocked_revision` is still `R1 > 0` must NOT carry forward the already-delivered
/// `agent_unsent_prompts` row onto the new `blocked_revision` or replay the original prompt and
/// attachments on the next Resume.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2784_later_continuation_pre_start_timeout_after_successful_resume_does_not_replay_original_prompt(
) {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, UnsentTaskPrompt};

    let workspace = crate::test_support::TestWorktree::new("row2784-after-resume-cont");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request().with_agent_defaults(
            crate::session::SessionAgentDefaults {
                provider: "dev-stub".into(),
                ..Default::default()
            },
        ))
        .unwrap();
    let attachment_rec = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row2784-after-resume-cont",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment_rec.id().to_string();

    let attachment = crate::session::PromptAttachment::new(
        "file:///tmp/r2784-delivered-once.txt",
        "text/plain",
        Some("r2784-delivered-once.txt".to_string()),
    )
    .with_contents_base64("UjI3ODRfREVMSVZFUkVEX09OQ0UK");
    let original_text = "R2784_DELIVERED_ONCE_WORDS";
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session_id.clone(),
        prompt: crate::session::PromptQueueItem::new(
            "row2784-after-resume-cont-prompt",
            &attachment_id,
            &agent_id,
            format!("/goal {original_text}"),
            crate::session::PromptStatus::Queued,
        )
        .with_attachments(vec![attachment.clone()]),
        force_queue: false,
        refresh_projection: true,
    };
    let submitted = runtime
        .submit_prepared_prompt(prepared)
        .await
        .expect("initial goal prompt starts");
    let PromptSubmissionOutcome::Started { prompt } = &submitted.outcome else {
        panic!("expected started outcome, got {:?}", submitted.outcome);
    };
    let old_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("initial run exists");

    // Simulate initial pre-start timeout: task is Blocked at R1 > 0 with saved unsent prompt.
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Block {
            task: prompt.id().to_string(),
            prompt: prompt.id().to_string(),
            reason: "pre-start timeout".into(),
        })
        .unwrap();
    runtime
        .settle_owned_provider_prompt(&session_id, old_run.id(), false, false, true)
        .await
        .unwrap();
    let first_blocked = runtime
        .owned
        .durable_state_store
        .agent_task(prompt.id())
        .unwrap()
        .expect("first blocked task exists");
    assert_eq!(first_blocked.state, ExecutionState::Blocked);
    assert!(first_blocked.blocked_revision > 0);
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::RecordUnsentTaskPrompt {
            task: first_blocked.task_id.clone(),
            blocked_revision: first_blocked.blocked_revision,
            prompt: UnsentTaskPrompt {
                text: original_text.to_string(),
                attachments: vec![attachment.clone()],
            },
        })
        .unwrap();

    // First Resume succeeds and delivers the original prompt + attachment to a live provider run.
    let agent_instance = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    runtime
        .resolve_blocked_task_command(
            &agent_instance,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap();
    until("first resumed prompt becomes active on provider", || {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id);
        let task = runtime
            .owned
            .durable_state_store
            .agent_task(&first_blocked.task_id)
            .unwrap();
        active.is_some()
            && task
                .as_ref()
                .is_some_and(|t| t.state == ExecutionState::Working && t.provider_run_id.is_some())
    })
    .await;
    let first_resumed = {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("first resumed prompt active")
    };
    assert!(first_resumed.prompt().contains(original_text));
    assert_eq!(
        first_resumed.attachments(),
        std::slice::from_ref(&attachment)
    );

    // Clear the active prompt while the /goal task stays Working (blocked_revision is still R1 > 0),
    // then prepare a later continuation (`task-catalog:...`) that hits a pre-start timeout.
    let resumed_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("resumed run exists");
    {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &agent_id);
    }
    let working_task = runtime
        .owned
        .durable_state_store
        .agent_task(&first_blocked.task_id)
        .unwrap()
        .expect("working task exists after resume");
    assert_eq!(working_task.state, ExecutionState::Working);
    assert_eq!(
        working_task.blocked_revision,
        first_blocked.blocked_revision
    );
    let crate::durable_state::agent_lifecycle::Outcome::Task(cont_task) = runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::PrepareCatalogContinuation {
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: working_task.prompt_id.clone(),
            run: resumed_run.id().to_string(),
            next_prompt: format!("task-catalog:{}", working_task.prompt_id),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        unreachable!()
    };

    {
        let mut agents = runtime.owned.agent_store.write();
        let mut updated = agents.get_agent(&agent_id).unwrap();
        updated.set_model(Some("row2784-after-resume-cont-model".into()));
        agents.restore_agent(updated);
    }
    runtime
        .owned
        .provider_store
        .mark_run_settings_stale(resumed_run.id())
        .unwrap();

    let probe = runtime.observe_provider_history_write_for_test(resumed_run.id());
    struct ReleaseWrite(Arc<tokio::sync::Notify>);
    impl Drop for ReleaseWrite {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let _release_probe = ReleaseWrite(Arc::clone(&probe.resume));
    runtime
        .apply_owned_structured_output_batch(
            &session_id,
            resumed_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("row2784-after-resume-cont-hold".into()),
                    bytes: b"still saving".to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(PROMPT_ANSWER, probe.reached.notified())
        .await
        .expect("resumed run history write must reach hold probe");

    let mut cont_text = runtime.owned.task_correction_text(&cont_task).unwrap();
    if let Some(goal) = runtime.owned.goal_continuation_context(&cont_task).unwrap() {
        cont_text.push('\n');
        cont_text.push_str(&goal);
    }
    let timeout_guard =
        crate::runtime::state::prompt_dispatch::override_pre_start_history_flush_timeout_for_test(
            Duration::from_millis(120),
        );
    tokio::time::timeout(
        PROMPT_ANSWER,
        runtime.dispatch_task_continuation(&cont_task, &attachment_id, cont_text),
    )
    .await
    .expect("later continuation pre-start timeout must return promptly")
    .unwrap();
    drop(timeout_guard);

    let second_blocked = runtime
        .owned
        .durable_state_store
        .agent_task(&first_blocked.task_id)
        .unwrap()
        .expect("second blocked task exists");
    assert_eq!(second_blocked.state, ExecutionState::Blocked);
    assert!(second_blocked.blocked_revision > first_blocked.blocked_revision);
    assert!(
        runtime
            .owned
            .durable_state_store
            .unsent_task_prompt(&second_blocked.task_id, second_blocked.blocked_revision)
            .unwrap()
            .is_none(),
        "later continuation pre-start timeout after successful Resume must not carry forward the already-delivered unsent prompt"
    );

    // Clear the history hold and Resume: must send task_resume_text, NOT the already-delivered original prompt/attachment.
    probe.resume.notify_one();
    runtime
        .flush_provider_history(resumed_run.id())
        .await
        .unwrap();
    runtime
        .resolve_blocked_task_command(
            &agent_instance,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap();
    until("second resumed prompt becomes active", || {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_some()
    })
    .await;
    let second_resumed = {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("second resumed prompt active")
    };
    assert!(
        second_resumed.prompt().starts_with("Your work was blocked")
            && !second_resumed.prompt().starts_with(original_text),
        "Resume after later continuation timeout must send task_resume_text, not replay already-delivered original prompt: {:?}",
        second_resumed.prompt()
    );
    assert!(
        second_resumed.attachments().is_empty(),
        "Resume after later continuation timeout must not replay already-delivered attachments: {:?}",
        second_resumed.attachments()
    );
    assert_eq!(
        second_resumed
            .prompt()
            .matches("Continue the owner's original goal")
            .count(),
        1,
        "goal continuation context must appear once: {:?}",
        second_resumed.prompt()
    );
}
