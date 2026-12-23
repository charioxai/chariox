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
                text.replace(' ', "-"),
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
