//! A turn that ends on the provider's usage limit goes on when usage is back, by the kernel alone.

use super::*;
use crate::agent::UsageLimitStopState;
use crate::config::UsageLimitResume;
use crate::durable_state::agent_lifecycle::ExecutionState;

use crate::runtime::state::usage_limit_runtime::ResumeReason;
use crate::runtime::state::usage_limit_stop_transitions::StopEvent;

const OWNER: &str = crate::session::DEFAULT_LOCAL_USER_ID;
const WEEKLY: &str =
    "Claude StopFailure [rate_limit]: You've hit your weekly limit \u{b7} resets 4pm (UTC)";

struct Lane {
    agent_id: String,
    run_id: String,
    prompt_id: String,
}

struct Team {
    runtime: Option<KernelRuntimeState>,
    config: crate::config::DaemonConfig,
    session_id: String,
    lanes: Vec<Lane>,
    worktree: std::path::PathBuf,
}

impl Drop for Team {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.worktree);
    }
}

fn config(resume: UsageLimitResume) -> crate::config::DaemonConfig {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.agents.usage_limit_resume = Some(resume);
    config
}

/// `count` agents with a fixture run that speaks Claude's failure protocol.
async fn team(config: crate::config::DaemonConfig, count: usize) -> Team {
    team_of(config, count, false).await
}

/// The first lane's turn is a step of a workflow run when `workflow_step`.
async fn team_of(config: crate::config::DaemonConfig, count: usize, workflow_step: bool) -> Team {
    team_on(config, count, workflow_step, "dev-stub").await
}

/// The lanes run as the claude provider, which has accounts to switch to.
async fn team_claude(config: crate::config::DaemonConfig, count: usize) -> Team {
    team_on(config, count, false, "claude").await
}

async fn team_on(
    config: crate::config::DaemonConfig,
    count: usize,
    workflow_step: bool,
    provider: &str,
) -> Team {
    let worktree = crate::test_support::test_workspace_root().join(format!(
        "chariox-usage-limit-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&worktree).unwrap();
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");
    let (session, first) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            worktree.to_string_lossy(),
            worktree.to_string_lossy(),
        ))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let mut agent_ids = vec![first.id().to_string()];
    for _ in 1..count {
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(crate::agent::CreateAgentRequest::new(
                &session_id,
                "dev-stub",
            ))
            .expect("agent should spawn");
        agent_ids.push(agent.id().to_string());
    }
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let mut lanes = Vec::new();
    for (index, agent_id) in agent_ids.iter().enumerate() {
        let workflow_step = workflow_step && index == 0;
        runtime
            .owned
            .agent_store
            .set_agent_runtime_profile_with_account_profile(
                agent_id,
                provider,
                Some("claude-haiku-5-5".to_string()),
                None,
                None,
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
        let run_id = format!("limited-run-{index}");
        let request = crate::provider::LaunchProviderRequest::new(
            &session_id,
            "claude",
            provider,
            "default",
            "claude-haiku-5-5",
        )
        .with_agent_id(agent_id);
        let mut run = crate::provider::RuntimeProviderRun::new(
            &run_id,
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "test-claude".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test-claude-runtime".to_string()),
            },
        );
        run.mark_running();
        let (agent_for_prompt, run_for_app) = (agent_id.clone(), run.clone());
        runtime
            .with_app_side_effect(move |app| {
                app.providers_mut().insert_run_for_test(run_for_app.clone());
                let attachment = crate::app::KernelSessionService::new(app).attach(
                    crate::attachment::AttachRequest::new(
                        run_for_app.session_id(),
                        "usage-limit-test",
                        crate::attachment::ClientCapabilityLevel::FullTerminal,
                    ),
                )?;
                // A prompt's id is its task's too, so no two lanes share one.
                let mut prompt = crate::session::PromptQueueItem::new(
                    format!("stopped-prompt-{index}"),
                    attachment.id(),
                    &agent_for_prompt,
                    "review this change",
                    crate::session::PromptStatus::Queued,
                );
                if workflow_step {
                    let mut sessions = app.sessions_mut();
                    let definition = sessions.create_workflow(run_for_app.session_id(), None)?;
                    let node = sessions.add_workflow_node(
                        run_for_app.session_id(),
                        definition.id(),
                        &agent_for_prompt,
                    )?;
                    let endpoint = sessions.create_workflow_endpoint(
                        run_for_app.session_id(),
                        definition.id(),
                        node.id(),
                        None,
                    )?;
                    let workflow_run = sessions.invoke_workflow_endpoint(
                        run_for_app.session_id(),
                        definition.id(),
                        endpoint.id(),
                        Some("review this change".to_string()),
                    )?;
                    prompt = prompt
                        .with_workflow_context(workflow_run.id(), workflow_run.node_runs()[0].id());
                }
                app.prompt_owner_submit_prepared_prompt(run_for_app.session_id(), prompt, false)
            })
            .await
            .unwrap();
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let prompt_id = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .expect("the turn is active")
            .id()
            .to_string();
        runtime
            .owned
            .mark_active_prompt_delivery(
                &session_id,
                agent_id,
                &prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(run_id.clone()),
                None,
            )
            .unwrap();
        lanes.push(Lane {
            agent_id: agent_id.clone(),
            run_id,
            prompt_id,
        });
    }
    Team {
        runtime: Some(runtime),
        config,
        session_id,
        lanes,
        worktree,
    }
}

impl Team {
    fn rt(&self) -> &KernelRuntimeState {
        self.runtime.as_ref().expect("the kernel runs")
    }

    fn agent(&self, lane: usize) -> crate::agent::AgentInstance {
        self.rt()
            .owned
            .agent_store
            .get_agent(&self.lanes[lane].agent_id)
            .unwrap()
    }

    fn stop(&self, lane: usize) -> Option<crate::agent::UsageLimitStop> {
        self.agent(lane).usage_limit_stop().cloned()
    }

    /// Writes a stop the way a kernel that went away left it, whatever the stop held.
    fn put_stop(&self, lane: usize, stop: crate::agent::UsageLimitStop) {
        self.rt()
            .owned
            .agent_store
            .change_usage_limit_stop(&self.lanes[lane].agent_id, |_| Some(Some(stop)))
            .unwrap()
            .expect("the stop is written");
    }

    /// The person's choice on the stripe, through the entry every client uses.
    async fn decide(
        &self,
        lane: usize,
        action: crate::local::UsageLimitStopAction,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.rt()
            .resolve_usage_limit_stop(
                &self.session_id,
                &self.lanes[lane].agent_id,
                OWNER,
                None,
                action,
            )
            .await
    }

    /// The provider refuses the resume that runs, too.
    async fn the_provider_still_refuses(&self, lane: usize) {
        let live = self
            .rt()
            .owned
            .provider_store
            .get_run_for_agent(&self.session_id, &self.lanes[lane].agent_id)
            .expect("the resume runs");
        self.rt()
            .fail_owned_provider_prompt(&self.session_id, live.id(), WEEKLY, true)
            .await
            .unwrap();
    }

    /// Applies one event of the stop's table the way every writer does; whether the held stop took it.
    async fn applies(&self, lane: usize, event: StopEvent<'_>) -> bool {
        self.rt()
            .apply_stop_event(&self.lanes[lane].agent_id, &event)
            .await
            .unwrap()
            .is_some()
    }

    async fn hit_the_limit(&self, lane: usize) {
        self.hit_the_limit_saying(lane, WEEKLY).await;
    }

    async fn hit_the_limit_saying(&self, lane: usize, message: &str) {
        self.rt()
            .fail_owned_provider_prompt(&self.session_id, &self.lanes[lane].run_id, message, true)
            .await
            .expect("the limit settles the turn");
    }

    /// The limit as the provider's structured output carries it: the turn's error frame, not a
    /// failure the kernel settles by itself.
    async fn hit_the_limit_in_provider_output(&self, lane: usize) {
        self.rt()
            .apply_owned_structured_output_batch(
                &self.session_id,
                &self.lanes[lane].run_id,
                Vec::new(),
                crate::provider::ProviderPromptSignalBatch {
                    terminal_failure: Some(WEEKLY.to_string()),
                    explicit_provider_error: true,
                    prompt_completed: true,
                    ..Default::default()
                },
            )
            .await
            .expect("the limit frame settles the turn");
    }

    /// The failed turn's own line in the transcript, not the stop notice or a dropped queued request.
    fn failed_turn_lines(&self, lane: usize) -> Vec<String> {
        self.rt()
            .owned
            .operational_history_store
            .load_session_history_entries(&self.session_id, Some(&self.lanes[lane].agent_id))
            .unwrap()
            .into_iter()
            .filter(|entry| entry.text.starts_with("You've hit your"))
            .map(|entry| entry.text)
            .collect()
    }

    fn has_turn(&self, lane: usize) -> bool {
        let session = self
            .rt()
            .owned
            .session_store
            .get_session(&self.session_id)
            .unwrap();
        self.rt()
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &self.lanes[lane].agent_id)
            .is_some()
    }

    /// The provider's named reset has passed: the stop's time moves back so the clock of the
    /// scheduler (the real one) finds it due.
    fn make_reset_due(&self, lane: usize) {
        let agent_id = self.lanes[lane].agent_id.clone();
        self.rt()
            .owned
            .agent_store
            .change_usage_limit_stop_durably(
                &self.rt().owned.durable_state_store,
                &agent_id,
                |agent| {
                    let mut stop = agent.usage_limit_stop().cloned()?;
                    let now = crate::session::unix_epoch_ms();
                    stop.stopped_at_ms = now.saturating_sub(7_200_000);
                    stop.resumes_at_ms = Some(now.saturating_sub(1_000));
                    Some(Some(stop))
                },
            )
            .unwrap();
    }

    /// A second account of the agent's provider with room: the person now has a real choice, so a
    /// usage stop raises its card.
    fn with_second_account(self) -> Self {
        let registry = &self.rt().owned.provider_account_profiles;
        let spare = registry
            .create_managed(OWNER, "claude", "Spare")
            .expect("a second account");
        crate::test_support::authenticate_provider_account(
            registry,
            OWNER,
            "claude",
            &spare.profile_id,
        )
        .expect("it is logged in");
        self
    }

    /// The cards the room shows for one agent, by id.
    fn cards(&self, lane: usize) -> Vec<String> {
        self.rt()
            .owned
            .session_store
            .get_session(&self.session_id)
            .unwrap()
            .active_interactions()
            .iter()
            .filter(|card| card.related_agent_id() == Some(self.lanes[lane].agent_id.as_str()))
            .map(|card| card.id().to_string())
            .collect()
    }

    /// The person's answer to a card, through the entry every client uses.
    async fn answer(&self, card: &str, choice: &str) {
        self.rt()
            .resolve_terminal_runtime_interaction(&self.session_id, card, choice, None, Some(OWNER))
            .await
            .expect("the card takes the answer");
    }

    /// Waits for the kernel's own task that applies an answer.
    async fn until(&self, lane: usize, reached: impl Fn(&crate::agent::UsageLimitStop) -> bool) {
        for _ in 0..200 {
            if self.stop(lane).is_some_and(|stop| reached(&stop)) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!(
            "the stop did not reach the expected state: {:?}",
            self.stop(lane)
        );
    }

    fn task_state(&self, lane: usize) -> Option<ExecutionState> {
        self.rt()
            .owned
            .durable_state_store
            .agent_turn_task(
                &self.session_id,
                &self.lanes[lane].agent_id,
                &self.lanes[lane].prompt_id,
            )
            .unwrap()
            .map(|task| task.state)
    }
}

#[tokio::test]
async fn row2950_usage_limit_card_is_the_only_exit_notice_whether_armed_or_asking() {
    for (resume, automatic) in [
        (UsageLimitResume::Automatic, true),
        (UsageLimitResume::Ask, false),
    ] {
        let team = team(config(resume), 1).await;
        let lane = &team.lanes[0];
        let limit = crate::provider::TurnOutcome::classify("claude", WEEKLY);
        assert_eq!(limit.kind, crate::provider::TurnOutcomeKind::UsageLimit);
        let exit = crate::provider::ProviderRunTermination::process_exit(
            1,
            crate::session::unix_epoch_ms(),
        )
        .with_process_failure(Some(&limit));
        let result = team
            .rt()
            .settle_unexpected_provider_run_exit_with_diagnostic(
                &team.session_id,
                &lane.run_id,
                &lane.agent_id,
                exit.clone(),
                Some(WEEKLY),
            )
            .await
            .unwrap();
        let stop = team.stop(0).expect("a usage stop must be recorded");
        assert_eq!(stop.prompt_id, lane.prompt_id);
        if automatic {
            assert!(matches!(stop.state, UsageLimitStopState::Armed { .. }));
        } else {
            assert_eq!(stop.state, UsageLimitStopState::Asking);
        }
        crate::runtime::state::assert_exit_lines(
            team.rt(),
            &team.session_id,
            &lane.agent_id,
            &lane.run_id,
            &[],
        );
        assert!(result.had_active_prompt);
        for pending in [false, true] {
            assert_eq!(result.exit_notice(pending, &exit, Some(WEEKLY)), None);
        }
    }
}

#[tokio::test]
async fn a_turn_that_ends_on_the_limit_asks_by_default_and_names_when_usage_is_back() {
    let team = team(config(UsageLimitResume::Ask), 1).await;

    team.hit_the_limit(0).await;

    let stop = team.stop(0).expect("the agent records the stop");
    assert_eq!(stop.state, UsageLimitStopState::Asking);
    assert_eq!(stop.prompt_id, team.lanes[0].prompt_id);
    assert_eq!(stop.provider, "dev-stub");
    assert!(
        stop.resumes_at_ms.is_some(),
        "the provider's own words name the time"
    );
    assert!(!team.has_turn(0));
}

#[tokio::test]
async fn a_weekly_limit_card_names_the_utc_reset_date() {
    let team = team_claude(crate::config::DaemonConfig::for_tests(), 1)
        .await
        .with_second_account();
    let day = chrono::Utc::now().date_naive() + chrono::Days::new(2);
    team.hit_the_limit_saying(
        0,
        &format!(
            "Claude StopFailure [rate_limit]: You've hit your weekly limit · resets {}, 4pm (UTC)",
            day.format("%b %-d")
        ),
    )
    .await;

    let session = team
        .rt()
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    let card = session
        .active_interactions()
        .iter()
        .find(|card| card.related_agent_id() == Some(team.lanes[0].agent_id.as_str()))
        .expect("the weekly limit raises a card");
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let expected = format!(
        "resets at {}.",
        crate::runtime::state::usage_limit_runtime::clock(reset, None)
    );
    assert!(card.message().ends_with(&expected), "{}", card.message());
    assert!(card.message().contains("UTC"), "{}", card.message());
}

#[tokio::test]
async fn an_armed_stop_says_when_the_kernel_resumes_instead_of_asking_to_send_again() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;

    team.hit_the_limit(0).await;

    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let expected_clock = crate::runtime::state::usage_limit_runtime::clock(reset, None);
    let lines = team.failed_turn_lines(0);
    assert_eq!(lines.len(), 1, "one failed-turn line: {lines:?}");
    let suffix = lines[0]
        .split_once("Resumes automatically at ")
        .map(|(_, rest)| rest)
        .unwrap_or("");
    assert_eq!(suffix, format!("{expected_clock}."), "{}", lines[0]);
    assert!(suffix.contains("UTC"), "{}", lines[0]);
    assert!(!lines[0].contains("send the request again"), "{}", lines[0]);
}

#[tokio::test]
async fn an_armed_stop_from_the_providers_error_frame_says_when_the_kernel_resumes() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;

    team.hit_the_limit_in_provider_output(0).await;

    assert!(matches!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Armed { .. }
    ));
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let expected_clock = crate::runtime::state::usage_limit_runtime::clock(reset, None);
    let lines = team.failed_turn_lines(0);
    assert_eq!(lines.len(), 1, "one failed-turn line: {lines:?}");
    let suffix = lines[0]
        .split_once("Resumes automatically at ")
        .map(|(_, rest)| rest)
        .unwrap_or("");
    assert_eq!(suffix, format!("{expected_clock}."), "{}", lines[0]);
    assert!(suffix.contains("UTC"), "{}", lines[0]);
    assert!(!lines[0].contains("send the request again"), "{}", lines[0]);
}

#[tokio::test]
async fn usage_limit_clock_uses_owner_time_zone_and_names_zone_when_absent() {
    // 1. Without an owner time zone, the formatted clock must explicitly name UTC.
    let no_tz_team = team(config(UsageLimitResume::Automatic), 1).await;
    no_tz_team.hit_the_limit(0).await;
    let reset_no_tz = no_tz_team.stop(0).unwrap().resumes_at_ms.unwrap();
    let expected_utc = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(reset_no_tz as i64)
        .map(|time| {
            if time.date_naive() == chrono::Utc::now().date_naive() {
                time.format("%H:%M UTC").to_string()
            } else {
                time.format("%b %-d %H:%M UTC").to_string()
            }
        })
        .unwrap();
    let no_tz_lines = no_tz_team.failed_turn_lines(0);
    assert_eq!(no_tz_lines.len(), 1, "{no_tz_lines:?}");
    assert!(
        no_tz_lines[0].contains(&expected_utc),
        "without owner_time_zone, expected explicit UTC clock `{expected_utc}` in: {}",
        no_tz_lines[0]
    );

    // 2. With an owner time zone (Asia/Tokyo, fixed UTC+9), format in that zone without UTC.
    let tz_team = team(config(UsageLimitResume::Automatic), 1).await;
    assert!(tz_team.rt().owned.record_owner_time_zone("Asia/Tokyo"));
    tz_team.hit_the_limit(0).await;
    let reset_tz = tz_team.stop(0).unwrap().resumes_at_ms.unwrap();
    let tokyo = chrono::FixedOffset::east_opt(9 * 3600).unwrap();
    let expected_tokyo = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(reset_tz as i64)
        .map(|time| {
            let local = time.with_timezone(&tokyo);
            let now_local = chrono::Utc::now().with_timezone(&tokyo);
            if local.date_naive() == now_local.date_naive() {
                local.format("%H:%M").to_string()
            } else {
                local.format("%b %-d %H:%M").to_string()
            }
        })
        .unwrap();
    let tz_lines = tz_team.failed_turn_lines(0);
    assert_eq!(tz_lines.len(), 1, "{tz_lines:?}");
    let tz_suffix = tz_lines[0]
        .split_once("Resumes automatically at ")
        .map(|(_, rest)| rest)
        .unwrap_or("");
    assert_eq!(
        tz_suffix,
        format!("{expected_tokyo}."),
        "with Asia/Tokyo owner_time_zone, expected `{expected_tokyo}` in: {}",
        tz_lines[0]
    );
    assert!(
        !tz_suffix.contains("UTC"),
        "with owner_time_zone set, clock must not print UTC: {}",
        tz_lines[0]
    );
}

#[tokio::test]
async fn asking_keeps_the_line_that_asks_to_send_again_in_the_providers_error_frame() {
    let team = team(config(UsageLimitResume::Ask), 1).await;

    team.hit_the_limit_in_provider_output(0).await;

    let lines = team.failed_turn_lines(0);
    assert_eq!(lines.len(), 1, "one failed-turn line: {lines:?}");
    assert!(lines[0].contains("send the request again"), "{}", lines[0]);
}

#[tokio::test]
async fn an_armed_stop_without_a_named_reset_says_it_resumes_when_usage_is_back() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;

    team.hit_the_limit_saying(
        0,
        "Claude StopFailure [rate_limit]: You've hit your usage limit",
    )
    .await;

    assert!(matches!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Armed { .. }
    ));
    let lines = team.failed_turn_lines(0);
    assert_eq!(lines.len(), 1, "one failed-turn line: {lines:?}");
    assert!(
        lines[0].ends_with("Resumes automatically when usage is back."),
        "{}",
        lines[0]
    );
}

#[tokio::test]
async fn asking_keeps_the_line_that_asks_to_send_the_request_again() {
    let team = team(config(UsageLimitResume::Ask), 1).await;

    team.hit_the_limit(0).await;

    let lines = team.failed_turn_lines(0);
    assert_eq!(lines.len(), 1, "one failed-turn line: {lines:?}");
    assert!(lines[0].contains("send the request again"), "{}", lines[0]);
    assert!(!lines[0].contains("Resumes automatically"), "{}", lines[0]);
}

/// The kernel stops and starts again over the same durable state.
async fn restarted(team: &mut Team) -> KernelRuntimeState {
    drop(team.runtime.take());
    // The old kernel's own tasks (a dispatched turn) end before it lets go of the durable state.
    let mut starts = 0;
    let app = loop {
        match DaemonApp::bootstrap(team.config.clone()) {
            Ok(app) => break app,
            Err(error) if starts < 200 => {
                starts += 1;
                tracing::debug!(%error, "the old kernel still holds the durable state");
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(error) => panic!("the kernel starts again: {error:?}"),
        }
    };
    owned_runtime_state(&Arc::new(Mutex::new(app))).await
}

/// One scheduler tick, and every resume it sent.
async fn tick(runtime: &KernelRuntimeState, now: u64) {
    for send in runtime.tick_usage_limit_stops(now).await.unwrap() {
        send.await.unwrap();
    }
}

fn count_resuming(team: &Team) -> usize {
    (0..team.lanes.len())
        .filter(|lane| {
            matches!(
                team.stop(*lane).map(|stop| stop.state),
                Some(UsageLimitStopState::Resuming { .. })
            )
        })
        .count()
}

#[tokio::test]
async fn with_no_agent_awake_the_kernel_resumes_every_stopped_agent_at_the_reset_staggered() {
    let team = team(config(UsageLimitResume::Automatic), 3).await;
    for lane in 0..3 {
        team.hit_the_limit(lane).await;
    }
    let reset = team
        .stop(0)
        .unwrap()
        .resumes_at_ms
        .expect("the provider named a time");
    for lane in 0..3 {
        assert_eq!(
            team.stop(lane).unwrap().state,
            UsageLimitStopState::Armed { at_ms: reset },
            "every agent on the account is armed for the one reset time"
        );
        assert!(!team.has_turn(lane));
    }

    // Before the reset nothing starts.
    tick(team.rt(), reset - 1).await;
    assert_eq!(count_resuming(&team), 0);

    // At the reset one agent resumes alone; once it has run a while the others follow faster.
    tick(team.rt(), reset).await;
    assert_eq!(count_resuming(&team), 1);
    tick(team.rt(), reset + 1_000).await;
    assert_eq!(
        count_resuming(&team),
        1,
        "the stagger holds the second agent back"
    );
    let stagger = super::super::usage_limit_pace::FIRST_ALONE_MS;
    tick(team.rt(), reset + stagger).await;
    assert_eq!(count_resuming(&team), 2);
    let next = super::super::usage_limit_pace::NEXT_AFTER_MS;
    tick(team.rt(), reset + stagger + next - 1).await;
    assert_eq!(count_resuming(&team), 2);
    tick(team.rt(), reset + stagger + next).await;
    assert_eq!(count_resuming(&team), 3);

    // Each agent goes on with a turn of its own in its own conversation.
    for lane in 0..3 {
        assert!(team.has_turn(lane), "agent {lane} has its turn back");
    }
}

/// An account that is still used up costs one refused turn per 20 seconds, however many agents wait,
/// and does not hold back the agents of another account.
#[tokio::test]
async fn a_new_limit_slows_the_agents_of_its_own_account_only() {
    use super::super::usage_limit_pace::{FIRST_ALONE_MS, NEXT_AFTER_MS};
    let team = team(config(UsageLimitResume::Automatic), 4).await;
    for lane in 0..4 {
        team.hit_the_limit(lane).await;
    }
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    team.put_stop(
        3,
        crate::agent::UsageLimitStop {
            account_profile: "another-account".into(),
            ..team.stop(3).unwrap()
        },
    );

    tick(team.rt(), reset).await;
    assert!(team.has_turn(3), "the other account goes on at the reset");
    let first = (0..3)
        .find(|&lane| team.has_turn(lane))
        .expect("one agent of the first account goes on");
    let rest: Vec<usize> = (0..3).filter(|&lane| lane != first).collect();
    assert_eq!(count_resuming(&team), 2);

    team.the_provider_still_refuses(first).await;
    // Its next try is a minute from the real time, which the test's clock has long passed.
    team.put_stop(
        first,
        crate::agent::UsageLimitStop {
            state: UsageLimitStopState::Armed {
                at_ms: reset + 60_000,
            },
            ..team.stop(first).unwrap()
        },
    );
    tick(team.rt(), reset + NEXT_AFTER_MS).await;
    assert!(rest.iter().all(|&lane| !team.has_turn(lane)));
    tick(team.rt(), reset + FIRST_ALONE_MS).await;
    let second = rest
        .iter()
        .copied()
        .find(|&lane| team.has_turn(lane))
        .expect("the next one tries alone");
    let third = rest.into_iter().find(|&lane| lane != second).unwrap();
    assert!(
        !team.has_turn(third),
        "only one tries alone after a new limit"
    );
    tick(team.rt(), reset + FIRST_ALONE_MS + NEXT_AFTER_MS).await;
    assert!(!team.has_turn(third), "it has not run long enough yet");
    tick(team.rt(), reset + 2 * FIRST_ALONE_MS).await;
    assert!(team.has_turn(third));
}

#[tokio::test]
async fn continue_on_paces_the_target_account_not_the_exhausted_account() {
    use super::super::usage_limit_pace::{FIRST_ALONE_MS, NEXT_AFTER_MS};
    let team = team(config(UsageLimitResume::Automatic), 3).await;
    for lane in 0..3 {
        team.hit_the_limit(lane).await;
    }
    let reset = team.stop(1).unwrap().resumes_at_ms.unwrap();

    // Move lane 0 to another account while its stop still names the old exhausted account, then resume it.
    team.rt()
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &team.lanes[0].agent_id,
            "dev-stub",
            Some("claude-haiku-5-5".to_string()),
            None,
            Some("other-account".to_string()),
            crate::provider::ProviderResumeState::default(),
        )
        .unwrap();
    let agent0 = team
        .rt()
        .owned
        .agent_store
        .get_agent(&team.lanes[0].agent_id)
        .unwrap();
    assert_eq!(agent0.provider_account_profile(), "other-account");
    team.rt()
        .resume_stopped_agent_now(&agent0, reset - 60_000)
        .await
        .unwrap();
    let_senders_run().await;

    // When the exhausted account's reset arrives 60s later, its remaining agents still start with one alone for 20s.
    tick(team.rt(), reset).await;
    let first = (1..3)
        .find(|&lane| team.has_turn(lane))
        .expect("one agent of the exhausted account tries alone");
    let second = (1..3).find(|&lane| lane != first).unwrap();
    assert!(!team.has_turn(second), "only one tries at reset");
    tick(team.rt(), reset + NEXT_AFTER_MS).await;
    assert!(
        !team.has_turn(second),
        "ContinueOn to another account must not fast-track the exhausted account"
    );
    tick(team.rt(), reset + FIRST_ALONE_MS).await;
    assert!(team.has_turn(second));
}

#[tokio::test]
async fn non_stopped_workflow_step_limit_resets_its_account_pace_and_owners_stay_isolated() {
    use super::super::usage_limit_pace::{FIRST_ALONE_MS, NEXT_AFTER_MS};
    let team = team_of(config(UsageLimitResume::Automatic), 4, true).await;
    // Lanes 1, 2, 3 hit the limit and get armed stops; lane 0 is a workflow step.
    for lane in 1..4 {
        team.hit_the_limit(lane).await;
    }
    let reset = team.stop(1).unwrap().resumes_at_ms.unwrap();

    // First agent runs alone for 20s and unlocks 5s pacing; second agent goes on at reset + 20s.
    tick(team.rt(), reset).await;
    tick(team.rt(), reset + FIRST_ALONE_MS).await;
    let remaining: Vec<usize> = (1..4).filter(|&lane| !team.has_turn(lane)).collect();
    assert_eq!(remaining.len(), 1);
    let last = remaining[0];

    // Workflow step lane 0 hits a usage limit: it records no stop, yet still resets the account pace.
    team.hit_the_limit(0).await;
    assert!(team.stop(0).is_none());

    tick(team.rt(), reset + FIRST_ALONE_MS + NEXT_AFTER_MS).await;
    assert!(
        !team.has_turn(last),
        "a non-stopped workflow step usage limit must reset fast pacing"
    );
    tick(team.rt(), reset + 2 * FIRST_ALONE_MS).await;
    assert!(team.has_turn(last));

    // Distinct owners sharing the same profile name keep independent paces.
    let now = reset + 3 * FIRST_ALONE_MS;
    team.rt()
        .owned
        .resume_pace_for("owner-a", "claude", "default", |pace| pace.claimed(now));
    assert!(!team
        .rt()
        .owned
        .resume_pace_for("owner-a", "claude", "default", |pace| {
            pace.lets_next_go(now + NEXT_AFTER_MS)
        }));
    assert!(team
        .rt()
        .owned
        .resume_pace_for("owner-b", "claude", "default", |pace| {
            pace.lets_next_go(now + NEXT_AFTER_MS)
        }));
}

#[tokio::test]
async fn a_restart_before_the_reset_loses_nothing() {
    let team = team(config(UsageLimitResume::Automatic), 2).await;
    for lane in 0..2 {
        team.hit_the_limit(lane).await;
    }
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();

    let mut team = team;
    let after = restarted(&mut team).await;

    for lane in 0..2 {
        let agent = after
            .owned
            .agent_store
            .get_agent(&team.lanes[lane].agent_id)
            .unwrap();
        assert_eq!(
            agent.usage_limit_stop().map(|stop| stop.state.clone()),
            Some(UsageLimitStopState::Armed { at_ms: reset }),
            "the stop is still armed on the restarted kernel"
        );
    }
    tick(&after, reset).await;
    let session = after
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    let running = team
        .lanes
        .iter()
        .filter(|lane| {
            after
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &lane.agent_id)
                .is_some()
        })
        .count();
    assert_eq!(
        running, 1,
        "the restarted kernel resumes at the reset, staggered"
    );
    let stagger = super::super::usage_limit_pace::FIRST_ALONE_MS;
    tick(&after, reset + stagger).await;
    let session = after
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    for lane in &team.lanes {
        assert!(
            after
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &lane.agent_id)
                .is_some(),
            "agent {} resumed after the stagger",
            lane.agent_id
        );
    }
}

#[tokio::test]
async fn the_provider_refusing_at_the_reset_is_retried_a_few_times_and_then_asks() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let mut at = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let waits = [60_000u64, 300_000, 900_000];
    let stagger = super::super::usage_limit_pace::FIRST_ALONE_MS;
    let mut ticked = 0;
    for (refused, wait) in waits.iter().enumerate() {
        // The scheduler's clock is the test's; it never runs back.
        ticked = at.max(ticked + stagger);
        tick(team.rt(), ticked).await;
        assert!(matches!(
            team.stop(0).unwrap().state,
            UsageLimitStopState::Resuming { .. }
        ));
        let live = team
            .rt()
            .owned
            .provider_store
            .get_run_for_agent(&team.session_id, &team.lanes[0].agent_id)
            .expect("the resume runs");
        // The provider still refuses.
        team.rt()
            .fail_owned_provider_prompt(&team.session_id, live.id(), WEEKLY, true)
            .await
            .unwrap();
        let stop = team.stop(0).unwrap();
        assert_eq!(stop.refused as usize, refused + 1);
        let UsageLimitStopState::Armed { at_ms } = stop.state else {
            panic!("armed again after refusal {}", refused + 1);
        };
        assert!(at_ms >= crate::session::unix_epoch_ms() + wait - 5_000);
        at = at_ms;
    }
    ticked = at.max(ticked + stagger);
    tick(team.rt(), ticked).await;
    let live = team
        .rt()
        .owned
        .provider_store
        .get_run_for_agent(&team.session_id, &team.lanes[0].agent_id)
        .unwrap();
    team.rt()
        .fail_owned_provider_prompt(&team.session_id, live.id(), WEEKLY, true)
        .await
        .unwrap();
    assert_eq!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Asking,
        "after the last retry the person is asked again"
    );
    assert_eq!(team.stop(0).unwrap().refused, 4);
    team.decide(0, crate::local::UsageLimitStopAction::ResumeWhenBack)
        .await
        .expect("an explicit Resume starts a new retry cycle without a meter");
    let rearmed = team.stop(0).unwrap();
    assert!(matches!(rearmed.state, UsageLimitStopState::Armed { .. }));
    assert_eq!(
        rearmed.refused, 0,
        "the explicit decision resets the exhausted retry budget"
    );
}

#[tokio::test]
async fn usage_limit_retry_at_reset_waits_for_retiring_provider_process() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.rt()
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &team.lanes[0].agent_id,
            "dev-stub",
            Some("distributed-scale-shared-pty".to_string()),
            None,
            None,
            crate::provider::ProviderResumeState::default(),
        )
        .unwrap();
    team.hit_the_limit(0).await;
    let stagger = super::super::usage_limit_pace::FIRST_ALONE_MS;
    let first_at = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let ticked = first_at.max(stagger);
    tick(team.rt(), ticked).await;
    let first_live = team
        .rt()
        .owned
        .provider_store
        .get_run_for_agent(&team.session_id, &team.lanes[0].agent_id)
        .expect("first retry launches a managed provider process");
    let first_id = first_live.id().to_string();
    let hold = team
        .rt()
        .with_app_side_effect(move |app| app.pty_mut().hold_retirement_for_test(&first_id))
        .await
        .expect("retirement hold should attach to the retry run");
    let releaser = tokio::spawn(async move {
        hold.entered().await;
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        hold.release();
    });

    team.rt()
        .fail_owned_provider_prompt(&team.session_id, first_live.id(), WEEKLY, true)
        .await
        .unwrap();
    let UsageLimitStopState::Armed { at_ms } = team.stop(0).unwrap().state else {
        panic!("usage limit must re-arm after refusal");
    };
    let next_tick = at_ms.max(ticked + stagger);
    tick(team.rt(), next_tick).await;
    releaser.await.unwrap();

    assert!(
        matches!(
            team.stop(0).unwrap().state,
            UsageLimitStopState::Resuming { .. }
        ),
        "second reset retry must not fail on a retiring PTY target: {:?}",
        team.stop(0)
    );
    let second_live = team
        .rt()
        .owned
        .provider_store
        .get_run_for_agent(&team.session_id, &team.lanes[0].agent_id)
        .expect("second retry run is live");
    assert_ne!(second_live.id(), first_live.id());
}

#[tokio::test]
async fn a_stopped_task_with_work_owed_goes_on_as_the_same_task() {
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = true;
    let team = team(config, 1).await;
    let agent = team.agent(0);
    let session = team
        .rt()
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    // The prompt carries an obligation, as a worker's does for its parent.
    team.rt()
        .owned
        .admit_agent_task(&crate::app::KernelPreparedPromptSubmission {
            session_id: team.session_id.clone(),
            prompt: team
                .rt()
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent.id())
                .unwrap(),
            force_queue: false,
            refresh_projection: false,
        })
        .unwrap();
    team.rt()
        .owned
        .durable_state_store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                owner: agent.owner_user_id().into(),
                room: team.session_id.clone(),
                agent: agent.id().into(),
                prompt: team.lanes[0].prompt_id.clone(),
                run: None,
                id: "owed".into(),
                kind: "message".into(),
                resource: None,
                now: crate::session::unix_epoch_ms(),
            },
        )
        .unwrap();
    let task_id = team
        .rt()
        .owned
        .durable_state_store
        .agent_turn_task(&team.session_id, agent.id(), &team.lanes[0].prompt_id)
        .unwrap()
        .unwrap()
        .task_id;

    team.hit_the_limit(0).await;
    assert_eq!(team.task_state(0), Some(ExecutionState::Blocked));
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    tick(team.rt(), reset).await;

    let task = team
        .rt()
        .owned
        .durable_state_store
        .agent_tasks(Some(&team.session_id), Some(agent.id()))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id == task_id)
        .unwrap();
    assert_eq!(
        task.state,
        ExecutionState::Working,
        "the same task works again"
    );
    assert!(team.has_turn(0));
}

#[tokio::test]
async fn asking_waits_for_the_person_and_an_agent_cannot_take_the_decision() {
    let team = team(config(UsageLimitResume::Ask), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();

    tick(team.rt(), reset - 1).await;
    assert_eq!(team.stop(0).unwrap().state, UsageLimitStopState::Asking);
    assert!(!team.has_turn(0));

    // A parent cannot arm it under Ask me.
    let refused = team
        .rt()
        .resolve_usage_limit_stop(
            &team.session_id,
            &team.lanes[0].agent_id,
            OWNER,
            Some("a-parent"),
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .expect_err("Ask me is the person's decision");
    assert!(
        refused
            .to_string()
            .contains("the person chose Ask me for usage limits"),
        "{refused}"
    );

    // The person arms it, and the kernel fires it at the reset.
    team.rt()
        .resolve_usage_limit_stop(
            &team.session_id,
            &team.lanes[0].agent_id,
            OWNER,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap();
    assert!(matches!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Armed { .. }
    ));
    // A parent may take an armed resume back.
    team.rt()
        .resolve_usage_limit_stop(
            &team.session_id,
            &team.lanes[0].agent_id,
            OWNER,
            Some("a-parent"),
            crate::local::UsageLimitStopAction::Cancel,
        )
        .await
        .unwrap();
    assert_eq!(team.stop(0).unwrap().state, UsageLimitStopState::Declined);
    tick(team.rt(), reset + 3_600_000).await;
    assert!(!team.has_turn(0), "a cancelled resume never fires");
}

/// The lane's turn as a plain task: nothing is owed on it, so a failed turn ends it Cancelled.
fn admit_plain_task(team: &Team, lane: usize) {
    let agent = team.agent(lane);
    let session = team
        .rt()
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    team.rt()
        .owned
        .admit_agent_task(&crate::app::KernelPreparedPromptSubmission {
            session_id: team.session_id.clone(),
            prompt: team
                .rt()
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent.id())
                .unwrap(),
            force_queue: false,
            refresh_projection: false,
        })
        .unwrap();
}

/// A worker's prompt carries an obligation, so its stopped task is the one the stop must bring back.
fn owe_work(team: &Team, lane: usize) -> String {
    admit_plain_task(team, lane);
    let agent = team.agent(lane);
    team.rt()
        .owned
        .durable_state_store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                owner: agent.owner_user_id().into(),
                room: team.session_id.clone(),
                agent: agent.id().into(),
                prompt: team.lanes[lane].prompt_id.clone(),
                run: None,
                id: "owed".into(),
                kind: "message".into(),
                resource: None,
                now: crate::session::unix_epoch_ms(),
            },
        )
        .unwrap();
    team.rt()
        .owned
        .durable_state_store
        .agent_turn_task(&team.session_id, agent.id(), &team.lanes[lane].prompt_id)
        .unwrap()
        .unwrap()
        .task_id
}

fn task_of(
    team: &Team,
    task_id: &str,
) -> crate::durable_state::agent_lifecycle::AgentTaskExecution {
    team.rt()
        .owned
        .durable_state_store
        .agent_tasks(Some(&team.session_id), None)
        .unwrap()
        .into_iter()
        .find(|task| task.task_id == task_id)
        .unwrap()
}

#[tokio::test]
async fn asking_raises_one_card_that_the_person_answers_and_the_blocked_task_card_stays_hidden() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let team = team_claude(config, 1).await.with_second_account();
    let task_id = owe_work(&team, 0);

    team.hit_the_limit(0).await;

    assert_eq!(task_of(&team, &task_id).state, ExecutionState::Blocked);
    let cards = team.cards(0);
    assert_eq!(
        cards.len(),
        1,
        "one decision, not the blocked task's card too: {cards:?}"
    );
    assert!(cards[0].starts_with("usage-limit-"), "{cards:?}");

    // The person's answer goes through the card, and the room's card is gone with it.
    team.answer(&cards[0], "resume_when_back").await;
    team.until(0, |stop| {
        matches!(stop.state, UsageLimitStopState::Armed { .. })
    })
    .await;
    assert!(
        team.cards(0).is_empty(),
        "an answered decision leaves no card"
    );
    // The armed resume of the task is exercised with a provider that can launch in
    // `a_task_that_hits_the_limit_again_after_its_resume_is_brought_back_as_the_same_task`.
}

#[tokio::test]
async fn a_decision_card_that_lost_its_reply_channel_is_raised_again() {
    let team = team_claude(crate::config::DaemonConfig::for_tests(), 1)
        .await
        .with_second_account();
    team.hit_the_limit(0).await;
    let first = team.cards(0);
    assert_eq!(first.len(), 1);
    // A restart leaves the card in the room with nobody to answer it.
    let lost = team
        .rt()
        .owned
        .pending_interactions
        .write()
        .get(&first[0])
        .and_then(|pending| pending.responder.lock().unwrap().take());
    assert!(lost.is_some());

    tick(team.rt(), crate::session::unix_epoch_ms()).await;
    let cards = team.cards(0);
    assert_eq!(cards, first, "the same decision is raised again");
    team.answer(&cards[0], "not_now").await;
    team.until(0, |stop| stop.state == UsageLimitStopState::Declined)
        .await;
    assert!(team.cards(0).is_empty());
}

#[tokio::test]
async fn a_task_that_hits_the_limit_again_after_its_resume_is_brought_back_as_the_same_task() {
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = true;
    let team = team(config, 1).await;
    let task_id = owe_work(&team, 0);
    let stagger = super::super::usage_limit_pace::FIRST_ALONE_MS;

    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    tick(team.rt(), reset).await;
    assert_eq!(task_of(&team, &task_id).state, ExecutionState::Working);

    // The task's continuation is a new turn; the provider refuses it too.
    let session = team
        .rt()
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    let continuation = team
        .rt()
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &team.lanes[0].agent_id)
        .expect("the task's continuation runs")
        .id()
        .to_string();
    assert_ne!(continuation, team.lanes[0].prompt_id);
    let live = team
        .rt()
        .owned
        .provider_store
        .get_run_for_agent(&team.session_id, &team.lanes[0].agent_id)
        .expect("the continuation runs");
    team.rt()
        .fail_owned_provider_prompt(&team.session_id, live.id(), WEEKLY, true)
        .await
        .unwrap();
    let stop = team.stop(0).unwrap();
    assert_eq!(
        stop.prompt_id, continuation,
        "the stop follows the turn that failed"
    );
    assert_eq!(task_of(&team, &task_id).state, ExecutionState::Blocked);
    let UsageLimitStopState::Armed { at_ms } = stop.state else {
        panic!("armed again after the refusal");
    };

    tick(team.rt(), at_ms.max(reset + stagger)).await;
    assert_eq!(
        task_of(&team, &task_id).state,
        ExecutionState::Working,
        "the same task works again, not a new prompt beside a blocked one"
    );
}

#[tokio::test]
async fn a_resume_taken_and_never_sent_is_sent_after_a_restart() {
    let mut team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let stop = team.stop(0).unwrap();
    let claimed_at = stop.resumes_at_ms.unwrap();
    // The kernel wrote the claim and went away before it admitted any turn.
    let taken = crate::agent::UsageLimitStop {
        state: serde_json::from_value(
            serde_json::json!({"state": "resuming", "since_ms": claimed_at}),
        )
        .unwrap(),
        ..stop
    };
    team.put_stop(0, taken);

    let after = restarted(&mut team).await;
    let session = after
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    assert!(
        after
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &team.lanes[0].agent_id)
            .is_none(),
        "no turn was admitted before the restart"
    );
    let later = claimed_at + 60_000;
    tick(&after, later).await;
    tick(&after, later + 1_000).await;
    let session = after
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    assert!(
        after
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &team.lanes[0].agent_id)
            .is_some(),
        "the resume the dead kernel took is sent, not cleared as done"
    );
}

#[tokio::test]
async fn a_resume_that_cannot_dispatch_stays_armed_for_the_next_tick() {
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = true;
    let team = team(config, 2).await;
    let task_id = owe_work(&team, 0);
    let stagger = super::super::usage_limit_pace::FIRST_ALONE_MS;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    // The agent ended up archived: its task cannot be resumed until it is back.
    team.rt()
        .owned
        .agent_store
        .archive_agent(
            &team.lanes[0].agent_id,
            true,
            &mut team.rt().owned.session_store.write(),
        )
        .unwrap();

    tick(team.rt(), reset).await;
    assert_eq!(
        task_of(&team, &task_id).state,
        ExecutionState::Blocked,
        "nothing was dispatched"
    );
    assert!(
        matches!(
            team.stop(0).unwrap().state,
            UsageLimitStopState::Armed { .. }
        ),
        "the failed resume is armed again, not consumed: {:?}",
        team.stop(0)
    );

    team.rt()
        .owned
        .agent_store
        .archive_agent(
            &team.lanes[0].agent_id,
            false,
            &mut team.rt().owned.session_store.write(),
        )
        .unwrap();
    tick(team.rt(), reset + 2 * stagger).await;
    assert_eq!(task_of(&team, &task_id).state, ExecutionState::Working);
}

/// The kernel admitted the resume and went away before it wrote that the resume was sent; the
/// restarted kernel and the time the stop is reached at come back.
async fn restarted_after_an_unrecorded_admission(team: &mut Team) -> (KernelRuntimeState, u64) {
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    // The kernel resumes at the clock it saves a turn start with, so the claim is at that clock.
    let claimed_at = crate::session::unix_epoch_ms();
    let due = crate::agent::UsageLimitStop {
        state: UsageLimitStopState::Armed { at_ms: claimed_at },
        ..team.stop(0).unwrap()
    };
    team.put_stop(0, due);
    tick(team.rt(), claimed_at).await;
    let admitted = team.stop(0).unwrap();
    let UsageLimitStopState::Resuming { since_ms, .. } = admitted.state else {
        panic!("the resume was claimed: {admitted:?}");
    };
    let unsent = crate::agent::UsageLimitStop {
        state: UsageLimitStopState::Resuming {
            since_ms,
            sent: false,
        },
        ..admitted
    };
    team.put_stop(0, unsent);
    (restarted(team).await, reset)
}

fn agent_has_turn(team: &Team, runtime: &KernelRuntimeState) -> bool {
    let session = runtime
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &team.lanes[0].agent_id)
        .is_some()
}

/// The turn ends the way the kernel settles one: the prompt leaves the agent and its settlement
/// is recorded.
fn finish_the_turn(team: &Team, runtime: &KernelRuntimeState, settled_at_ms: u64) {
    let session = runtime
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    let completed = runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &team.lanes[0].agent_id)
        .expect("a turn ends");
    runtime
        .owned
        .operational_history_store
        .record_prompt_settlement(
            false,
            &team.session_id,
            &team.lanes[0].agent_id,
            completed.id(),
            None,
            settled_at_ms,
            "completed",
            None,
        );
}

fn assert_no_second_resume(team: &Team, runtime: &KernelRuntimeState) {
    assert!(
        !agent_has_turn(team, runtime),
        "no second resume after the continuation finished"
    );
    assert!(
        runtime
            .owned
            .agent_store
            .get_agent(&team.lanes[0].agent_id)
            .unwrap()
            .usage_limit_stop()
            .is_none(),
        "the agent is back, its stop is cleared"
    );
}

#[tokio::test]
async fn a_resume_admitted_before_the_kernel_recorded_it_is_not_sent_again_after_a_restart() {
    let mut team = team(config(UsageLimitResume::Automatic), 1).await;
    let (after, reset) = restarted_after_an_unrecorded_admission(&mut team).await;
    assert!(
        agent_has_turn(&team, &after),
        "the admitted continuation runs again on the restarted kernel"
    );
    tick(&after, reset + 60_000).await;
    // The continuation finishes, and the kernel must not send it a second time.
    finish_the_turn(&team, &after, reset + 90_000);
    tick(&after, reset + 120_000).await;
    tick(&after, reset + 180_000).await;
    assert_no_second_resume(&team, &after);
}

#[tokio::test]
async fn a_continuation_that_finished_before_the_first_tick_after_a_restart_is_not_sent_again() {
    finished_before_the_first_tick_is_not_sent_again(config(UsageLimitResume::Automatic)).await;
}

/// Settlements are not saved without operational history; the receipt is the kernel's own.
#[tokio::test]
async fn a_continuation_that_finished_is_not_sent_again_when_history_is_not_captured() {
    let mut config = config(UsageLimitResume::Automatic);
    config.user_config.history.operational.enabled = false;
    finished_before_the_first_tick_is_not_sent_again(config).await;
}

async fn finished_before_the_first_tick_is_not_sent_again(config: crate::config::DaemonConfig) {
    let mut team = team(config, 1).await;
    let (after, reset) = restarted_after_an_unrecorded_admission(&mut team).await;
    finish_the_turn(&team, &after, reset + 30_000);
    tick(&after, reset + 60_000).await;
    tick(&after, reset + 120_000).await;
    tick(&after, reset + 180_000).await;
    assert_no_second_resume(&team, &after);
}

#[tokio::test]
async fn a_task_continuation_that_finished_before_the_first_tick_after_a_restart_is_not_sent_again()
{
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = true;
    let mut team = team(config, 1).await;
    let task_id = owe_work(&team, 0);
    let (after, reset) = restarted_after_an_unrecorded_admission(&mut team).await;
    let task = after
        .owned
        .durable_state_store
        .agent_tasks(Some(&team.session_id), None)
        .unwrap()
        .into_iter()
        .find(|task| task.task_id == task_id)
        .unwrap();
    assert_ne!(
        task.state,
        ExecutionState::Blocked,
        "the owner's resume reached the task"
    );
    if agent_has_turn(&team, &after) {
        finish_the_turn(&team, &after, reset + 30_000);
    }
    tick(&after, reset + 60_000).await;
    tick(&after, reset + 120_000).await;
    tick(&after, reset + 180_000).await;
    assert_no_second_resume(&team, &after);
}

#[tokio::test]
async fn a_decision_board_that_is_full_does_not_hold_back_another_agents_resume() {
    let mut config = config(UsageLimitResume::Ask);
    config.room_agent_tools = true;
    // The owner's board takes eight decisions; the ninth agent's card cannot be raised.
    let team = team(config, 10).await;
    let mut by_id: Vec<usize> = (0..10).collect();
    by_id.sort_by(|a, b| team.lanes[*a].agent_id.cmp(&team.lanes[*b].agent_id));
    for lane in &by_id {
        team.hit_the_limit(*lane).await;
    }
    let (uncarded, last) = (by_id[8], by_id[9]);
    assert!(team.cards(uncarded).is_empty(), "the board is full");
    // The person chose to resume the last agent, whom the scheduler reaches after the stuck one.
    team.rt()
        .resolve_usage_limit_stop(
            &team.session_id,
            &team.lanes[last].agent_id,
            OWNER,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap();
    let reset = team.stop(last).unwrap().resumes_at_ms.unwrap();

    tick(team.rt(), reset).await;
    assert!(
        team.has_turn(last),
        "the agent that was told to resume goes on"
    );
}

/// The Room's owner cancels the task on purpose.
async fn owner_cancels(team: &Team, task_id: &str) {
    let attachment_id = team
        .rt()
        .owned
        .attachment_store
        .list_session_attachment_ids(&team.session_id)
        .remove(0);
    let request = crate::local::CancelAgentTaskRequest {
        session_id: team.session_id.clone(),
        attachment_id,
        task_id: task_id.to_string(),
        revision: task_of(team, task_id).revision,
    };
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "usage-limit-owner-cancel",
        None,
        None,
        &crate::local::LocalDaemonRequest::CancelAgentTask(request.clone()),
    );
    command.caller.user_id = Some(OWNER.into());
    command.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
    team.rt()
        .cancel_owner_agent_task(&command, request)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_owner_cancel_of_the_stopped_task_ends_the_armed_resume_and_starts_no_prompt() {
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = true;
    let team = team(config, 1).await;
    let task_id = owe_work(&team, 0);
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    assert!(matches!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Armed { .. }
    ));

    owner_cancels(&team, &task_id).await;
    assert_eq!(task_of(&team, &task_id).state, ExecutionState::Cancelled);

    tick(team.rt(), reset).await;
    assert!(!team.has_turn(0), "cancelled work is not started again");
    assert_eq!(team.stop(0), None, "the cancel ends the stop");
}

#[tokio::test]
async fn an_owner_cancel_after_the_resume_is_claimed_and_before_it_is_sent_starts_no_prompt() {
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = true;
    let team = team(config, 1).await;
    let task_id = owe_work(&team, 0);
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();

    // The tick has claimed the resume; its sender has not run yet.
    let sends = team.rt().tick_usage_limit_stops(reset).await.unwrap();
    assert!(matches!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Resuming { .. }
    ));
    owner_cancels(&team, &task_id).await;
    for send in sends {
        send.await.unwrap();
    }

    assert!(!team.has_turn(0), "cancelled work is not started again");
    assert_eq!(team.stop(0), None, "the cancel ends the stop");
}

#[tokio::test]
async fn a_plain_task_the_limit_cancelled_still_resumes_when_usage_is_back() {
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = true;
    let team = team(config, 1).await;
    admit_plain_task(&team, 0);

    team.hit_the_limit(0).await;

    assert_eq!(
        team.task_state(0),
        Some(ExecutionState::Cancelled),
        "a failed plain turn ends its task Cancelled"
    );
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    tick(team.rt(), reset - 1).await;
    assert!(matches!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Armed { .. }
    ));

    tick(team.rt(), reset).await;
    assert!(team.has_turn(0), "the failure is not a decision to stop");
}

/// Decision 221: a turn that a guest wrote in and that goes on after the limit is for the guest still: it has no words of
/// calls, also when the person writes into it.
#[tokio::test]
async fn row_1936_a_turn_of_a_guest_that_goes_on_after_the_limit_stays_the_guests() {
    use crate::session::PromptWriter;
    for guest in [false, true] {
        let mut config = config(UsageLimitResume::Automatic);
        config.room_agent_tools = true;
        let team = team(config, 1).await;
        admit_plain_task(&team, 0);
        let (room, agent) = (&team.session_id, &team.lanes[0].agent_id);
        if guest {
            team.rt()
                .note_someone_writes(room, agent, Ok((PromptWriter::Guest, None)))
                .expect("the turn runs");
        }

        team.hit_the_limit(0).await;
        let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
        tick(team.rt(), reset).await;
        team.rt()
            .note_someone_writes(room, agent, Ok((PromptWriter::Person, None)))
            .expect("the work goes on");
        let session = team.rt().owned.session_store.get_session(room).unwrap();
        assert_eq!(
            team.rt().person_asked_at(&session, agent).is_some(),
            !guest,
            "guest {guest}: the person wrote into the turn after the limit"
        );
    }
}

/// The task the limit cancelled on a plain turn: nothing was owed on it, so its failure ended it.
fn failure_cancelled_task(team: &Team, lane: usize) -> String {
    admit_plain_task(team, lane);
    let task_id = team
        .rt()
        .owned
        .durable_state_store
        .agent_turn_task(
            &team.session_id,
            &team.lanes[lane].agent_id,
            &team.lanes[lane].prompt_id,
        )
        .unwrap()
        .unwrap()
        .task_id;
    task_id
}

#[tokio::test]
async fn an_owner_cancel_of_a_task_the_limit_already_cancelled_ends_the_armed_resume() {
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = true;
    let team = team(config, 1).await;
    let task_id = failure_cancelled_task(&team, 0);
    team.hit_the_limit(0).await;
    assert_eq!(task_of(&team, &task_id).state, ExecutionState::Cancelled);
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();

    owner_cancels(&team, &task_id).await;

    tick(team.rt(), reset).await;
    assert!(!team.has_turn(0), "the owner cancelled this work");
    assert_eq!(team.stop(0), None, "the cancel ends the stop");
}

#[tokio::test]
async fn an_owner_cancel_of_a_task_the_limit_already_cancelled_beats_a_claimed_resume() {
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = true;
    let team = team(config, 1).await;
    let task_id = failure_cancelled_task(&team, 0);
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();

    let sends = team.rt().tick_usage_limit_stops(reset).await.unwrap();
    assert!(matches!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Resuming { .. }
    ));
    owner_cancels(&team, &task_id).await;
    for send in sends {
        send.await.unwrap();
    }

    assert!(!team.has_turn(0), "the owner cancelled this work");
    assert_eq!(team.stop(0), None, "the cancel ends the stop");
}

#[tokio::test]
async fn a_workflow_step_the_limit_failed_is_not_continued_outside_its_run() {
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = true;
    let team = team_of(config, 1, true).await;
    admit_plain_task(&team, 0);

    team.hit_the_limit(0).await;

    let session = team
        .rt()
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    assert!(
        session
            .workflow_runs()
            .iter()
            .all(|run| run.status() == crate::session::WorkflowRunStatus::Failed),
        "the limit fails the step's run"
    );
    let reset = crate::provider::usage_limit_reset_at_ms(WEEKLY, crate::session::unix_epoch_ms())
        .expect("the provider names the reset");
    tick(team.rt(), reset).await;
    assert!(
        !team.has_turn(0),
        "a step has no continuation outside its run"
    );
    assert_eq!(team.stop(0), None, "the stop ends instead of staying armed");
}

#[tokio::test]
async fn a_workflow_step_the_limit_failed_needs_no_kept_task_to_stay_in_its_run() {
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = false;
    let team = team_of(config, 1, true).await;
    assert_eq!(
        team.rt()
            .owned
            .durable_state_store
            .agent_tasks(Some(&team.session_id), None)
            .unwrap(),
        vec![],
        "with the tools off no task is retained for the step"
    );

    team.hit_the_limit(0).await;

    let reset = crate::provider::usage_limit_reset_at_ms(WEEKLY, crate::session::unix_epoch_ms())
        .expect("the provider names the reset");
    tick(team.rt(), reset).await;
    assert!(
        !team.has_turn(0),
        "a step has no continuation outside its run"
    );
    assert_eq!(team.stop(0), None, "the step arms no stop");
}

/// Lets the sender tasks a claim spawned run.
async fn let_senders_run() {
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
}

#[tokio::test]
async fn a_manual_resume_that_finds_the_scheduler_holding_the_claim_sends_nothing() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    // The scheduler took the claim; its stop is not stored as going on yet.
    team.rt()
        .owned
        .usage_limit_sends
        .lock()
        .unwrap()
        .insert(team.lanes[0].agent_id.clone());

    team.rt()
        .resume_stopped_agent_now(&team.agent(0), reset)
        .await
        .unwrap();
    let_senders_run().await;

    assert!(!team.has_turn(0), "the claim is the scheduler's alone");
    assert!(matches!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Armed { .. }
    ));
}

#[tokio::test]
async fn a_manual_resume_decided_on_a_stop_the_scheduler_already_resumed_sends_nothing_more() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    // The person's decision read the armed stop; the scheduler then resumes, and the turn ends.
    tick(team.rt(), reset).await;
    assert!(team.has_turn(0), "the scheduler resumed the agent");
    finish_the_turn(&team, team.rt(), reset + 1);

    team.rt()
        .resume_stopped_agent_now(&team.agent(0), reset + 2)
        .await
        .unwrap();
    let_senders_run().await;

    assert!(
        !team.has_turn(0),
        "the same continuation is not submitted a second time"
    );
}

/// The scheduler selected the armed stop and is about to claim it when the person declines.
async fn a_decline_between_the_schedulers_selection_and_its_claim(
    action: crate::local::UsageLimitStopAction,
) {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let selected = team.stop(0).unwrap();
    assert!(matches!(selected.state, UsageLimitStopState::Armed { .. }));
    team.decide(0, action).await.unwrap();

    let claimed = team
        .rt()
        .claim_resume(&team.agent(0), reset, ResumeReason::Due(&selected))
        .await
        .unwrap();
    let_senders_run().await;

    assert_eq!(claimed, None, "the declined stop is not claimed");
    assert!(!team.has_turn(0), "no continuation is sent");
    assert!(matches!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Declined
    ));
}

#[tokio::test]
async fn a_decline_between_the_schedulers_selection_and_its_claim_cases() {
    {
        eprintln!("case: a_cancel_between_the_schedulers_selection_and_its_claim_is_not_overwritten_and_sends_nothing");
        a_decline_between_the_schedulers_selection_and_its_claim(
            crate::local::UsageLimitStopAction::Cancel,
        )
        .await;
    }
    {
        eprintln!("case: a_not_now_between_the_schedulers_selection_and_its_claim_is_not_overwritten_and_sends_nothing");
        a_decline_between_the_schedulers_selection_and_its_claim(
            crate::local::UsageLimitStopAction::NotNow,
        )
        .await;
    }
}

#[tokio::test]
async fn a_cancel_before_the_tick_leaves_the_stop_declined_and_the_tick_sends_nothing() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    team.decide(0, crate::local::UsageLimitStopAction::Cancel)
        .await
        .unwrap();

    tick(team.rt(), reset).await;
    tick(team.rt(), reset + 60_000).await;

    assert!(!team.has_turn(0));
    assert!(matches!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Declined
    ));
}

#[tokio::test]
async fn a_scheduled_claim_of_a_stop_that_was_armed_again_for_later_waits() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let selected = team.stop(0).unwrap();
    // The stop moved on after the selection: its time has not come.
    let later = crate::agent::UsageLimitStop {
        state: UsageLimitStopState::Armed {
            at_ms: reset + 60_000,
        },
        ..selected.clone()
    };
    team.put_stop(0, later.clone());

    let claimed = team
        .rt()
        .claim_resume(&team.agent(0), reset, ResumeReason::Due(&selected))
        .await
        .unwrap();

    assert_eq!(claimed, None);
    assert_eq!(team.stop(0), Some(later));
}

#[tokio::test]
async fn a_scheduled_claim_of_the_stop_of_an_earlier_turn_leaves_the_stop_of_the_newer_one() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let selected = team.stop(0).unwrap();
    // A newer turn ended on the limit after the selection, and its stop is due as well.
    let newer = crate::agent::UsageLimitStop {
        prompt_id: "a-newer-turn".into(),
        ..selected.clone()
    };
    team.put_stop(0, newer.clone());

    let claimed = team
        .rt()
        .claim_resume(&team.agent(0), reset, ResumeReason::Due(&selected))
        .await
        .unwrap();

    assert_eq!(claimed, None, "the newer stop is not the one selected");
    assert_eq!(team.stop(0), Some(newer));
}

#[tokio::test]
async fn a_stop_claimed_once_is_not_claimed_again_by_a_second_claim_that_selected_it_too() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let selected = team.stop(0).unwrap();
    let first = team
        .rt()
        .claim_resume(&team.agent(0), reset, ResumeReason::Due(&selected))
        .await
        .unwrap();
    assert_eq!(
        first.map(|(stop, _)| stop),
        Some(selected.clone()),
        "the first claim takes the stop it selected"
    );
    // The first send ended, so the per-agent claim is free again; the stop itself says it is taken.
    team.rt().end_resume_send(&team.agent(0));

    let second = team
        .rt()
        .claim_resume(&team.agent(0), reset + 60_000, ResumeReason::Due(&selected))
        .await
        .unwrap();

    assert_eq!(second, None);
    assert!(matches!(
        team.stop(0).unwrap().state,
        UsageLimitStopState::Resuming { sent: false, .. }
    ));
}

#[tokio::test]
async fn a_decline_decided_on_a_stop_the_scheduler_already_claimed_is_refused_and_leaves_the_resume(
) {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    // The person was shown the armed stop; the scheduler claims it before the decision is stored.
    let shown = team.stop(0).unwrap();
    tick(team.rt(), reset).await;
    assert!(team.has_turn(0), "the scheduler resumed the agent");
    let resumed = team.stop(0).unwrap();
    assert!(matches!(
        resumed.state,
        UsageLimitStopState::Resuming { .. }
    ));

    team.rt()
        .decide_usage_limit_stop(
            &team.lanes[0].agent_id,
            &StopEvent::Decline { shown: &shown },
        )
        .await
        .expect_err("the decision was made on a stop that moved on");

    assert_eq!(team.stop(0), Some(resumed), "the resume is not overwritten");
}

#[tokio::test]
async fn a_cancel_while_the_resume_is_claimed_or_sent_is_refused_and_the_continuation_goes_on() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let selected = team.stop(0).unwrap();
    // Claimed, not yet sent.
    team.rt()
        .claim_resume(&team.agent(0), reset, ResumeReason::Due(&selected))
        .await
        .unwrap()
        .expect("the stop is claimed");
    let claimed = team.stop(0).unwrap();
    team.decide(0, crate::local::UsageLimitStopAction::Cancel)
        .await
        .expect_err("a claimed resume is not waiting for a decision");
    assert_eq!(team.stop(0), Some(claimed));
    team.rt().end_resume_send(&team.agent(0));

    // Sent: the same.
    let sent = crate::agent::UsageLimitStop {
        state: UsageLimitStopState::Resuming {
            since_ms: reset,
            sent: true,
        },
        ..selected
    };
    team.put_stop(0, sent.clone());
    team.decide(0, crate::local::UsageLimitStopAction::NotNow)
        .await
        .expect_err("a sent resume is not waiting for a decision");
    assert_eq!(team.stop(0), Some(sent));
}

#[tokio::test]
async fn a_resume_when_back_decided_on_a_stop_a_cancel_already_declined_is_refused() {
    let team = team(config(UsageLimitResume::Ask), 1).await;
    team.hit_the_limit(0).await;
    let shown = team.stop(0).unwrap();
    assert_eq!(shown.state, UsageLimitStopState::Asking);
    team.decide(0, crate::local::UsageLimitStopAction::Cancel)
        .await
        .unwrap();
    let declined = team.stop(0).unwrap();

    // The person's other window was shown the stop before the cancel and arms it now.
    team.rt()
        .decide_usage_limit_stop(
            &team.lanes[0].agent_id,
            &StopEvent::Arm {
                shown: &shown,
                at_ms: 1,
            },
        )
        .await
        .expect_err("the cancel came first");

    assert_eq!(team.stop(0), Some(declined));
}

#[tokio::test]
async fn a_person_who_chooses_to_go_on_resumes_a_stop_they_declined_earlier() {
    let team = team(config(UsageLimitResume::Ask), 1).await;
    team.hit_the_limit(0).await;
    team.decide(0, crate::local::UsageLimitStopAction::NotNow)
        .await
        .unwrap();
    let now = crate::session::unix_epoch_ms();

    team.rt()
        .resume_stopped_agent_now(&team.agent(0), now)
        .await
        .unwrap();
    let_senders_run().await;

    assert!(
        team.has_turn(0),
        "the later decision is the person's to make"
    );
}

#[tokio::test]
async fn a_settle_selected_before_the_resumed_turn_hit_the_limit_again_leaves_the_new_stop() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    tick(team.rt(), reset).await;
    let selected = team.stop(0).unwrap();
    let UsageLimitStopState::Resuming { since_ms, .. } = selected.state else {
        panic!("the resume was claimed: {selected:?}");
    };
    // The scheduler selected the sent resume as settled; the provider then refused it again.
    team.the_provider_still_refuses(0).await;
    let refused = team.stop(0).unwrap();
    assert!(matches!(refused.state, UsageLimitStopState::Armed { .. }));

    let settled = team
        .applies(
            0,
            StopEvent::Settle {
                selected: &selected,
                now: since_ms + 60_000,
            },
        )
        .await;

    assert!(!settled, "the stop it selected is gone");
    assert_eq!(team.stop(0), Some(refused), "the retry stays armed");
}

#[tokio::test]
async fn a_person_who_goes_on_after_the_stop_settled_sends_nothing() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    tick(team.rt(), reset).await;
    finish_the_turn(&team, team.rt(), reset + 1);
    tick(team.rt(), reset + 60_000).await;
    assert_eq!(
        team.stop(0),
        None,
        "the resumed turn ended without the limit"
    );

    team.rt()
        .resume_stopped_agent_now(&team.agent(0), reset + 61_000)
        .await
        .unwrap();
    let_senders_run().await;

    assert!(!team.has_turn(0), "there is no stop to resume");
}

#[tokio::test]
async fn a_sent_mark_that_arrives_after_the_resumed_turn_hit_the_limit_again_leaves_the_new_stop() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    tick(team.rt(), reset).await;
    team.the_provider_still_refuses(0).await;
    let refused = team.stop(0).unwrap();
    assert!(matches!(refused.state, UsageLimitStopState::Armed { .. }));

    let marked = team.applies(0, StopEvent::Sent { since_ms: reset }).await;

    assert!(!marked, "the claim it was sent for is gone");
    assert_eq!(team.stop(0), Some(refused));
}

#[tokio::test]
async fn a_lost_claim_selected_before_its_continuation_was_recorded_sent_is_not_armed_again() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let selected = crate::agent::UsageLimitStop {
        state: UsageLimitStopState::Resuming {
            since_ms: reset,
            sent: false,
        },
        ..team.stop(0).unwrap()
    };
    team.put_stop(0, selected.clone());
    // The kernel recorded the continuation as sent after the scheduler selected the stop.
    assert!(team.applies(0, StopEvent::Sent { since_ms: reset }).await);
    let sent = team.stop(0).unwrap();

    let lost = team
        .applies(
            0,
            StopEvent::Lost {
                selected: &selected,
                now: reset + 5_000,
            },
        )
        .await;

    assert!(!lost);
    assert_eq!(team.stop(0), Some(sent));
}

#[tokio::test]
async fn a_refused_send_does_not_restore_a_stop_the_provider_refused_in_the_meantime() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let before = team.stop(0).unwrap();
    tick(team.rt(), reset).await;
    team.the_provider_still_refuses(0).await;
    let refused = team.stop(0).unwrap();
    assert_eq!(refused.refused, 1);

    let restored = team
        .applies(
            0,
            StopEvent::Retain {
                since_ms: reset,
                restore: &before,
            },
        )
        .await;

    assert!(!restored, "the claim it belonged to is over");
    assert_eq!(team.stop(0), Some(refused));
}

#[tokio::test]
async fn a_drop_for_the_cancelled_task_of_an_earlier_turn_leaves_the_stop_of_a_newer_turn() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let earlier = team.stop(0).unwrap().prompt_id;
    let newer = crate::agent::UsageLimitStop {
        prompt_id: "a-newer-turn".into(),
        ..team.stop(0).unwrap()
    };
    team.put_stop(0, newer.clone());

    let dropped = team
        .applies(
            0,
            StopEvent::Drop {
                prompt_id: &earlier,
            },
        )
        .await;

    assert!(!dropped);
    assert_eq!(team.stop(0), Some(newer));
}

impl Team {
    /// The agent goes on by a route of its own (a settings change and a prompt, an urgent
    /// prompt): a new turn runs on `account`, and nobody took the stop.
    async fn goes_on_on(&self, lane: usize, account: &str) {
        let agent_id = &self.lanes[lane].agent_id;
        let request = crate::provider::LaunchProviderRequest::new(
            &self.session_id,
            "claude",
            "claude",
            account,
            "claude-haiku-5-5",
        )
        .with_agent_id(agent_id);
        let mut run = crate::provider::RuntimeProviderRun::new(
            "continued-run",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "test-claude".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test-claude-runtime".to_string()),
            },
        );
        run.mark_running();
        self.rt()
            .with_app_side_effect(move |app| {
                app.providers_mut().insert_run_for_test(run);
                let attachment = crate::app::KernelSessionService::new(app).attach(
                    crate::attachment::AttachRequest::new(
                        &self.session_id,
                        "usage-limit-continue",
                        crate::attachment::ClientCapabilityLevel::FullTerminal,
                    ),
                )?;
                let prompt = crate::session::PromptQueueItem::new(
                    "continued-prompt",
                    attachment.id(),
                    agent_id,
                    "go on",
                    crate::session::PromptStatus::Queued,
                );
                app.prompt_owner_submit_prepared_prompt(&self.session_id, prompt, false)
            })
            .await
            .unwrap();
        let owned = &self.rt().owned;
        let session = owned.session_store.get_session(&self.session_id).unwrap();
        let active = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .expect("the continuation is admitted");
        assert_eq!(active.prompt(), "go on");
        owned
            .mark_active_prompt_delivery(
                &self.session_id,
                agent_id,
                active.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some("continued-run".to_string()),
                None,
            )
            .unwrap();
    }

    async fn finishes_on(&self, account: &str) {
        self.goes_on_on(0, account).await;
        self.rt()
            .settle_owned_provider_prompt(&self.session_id, "continued-run", true, false, true)
            .await
            .unwrap();
        assert!(
            !self.has_turn(0),
            "the other-account turn finished before the tick"
        );
    }
}

#[tokio::test]
async fn an_unanswered_card_closes_at_the_named_reset_without_resuming_work() {
    // The stripe card at the stop is the default policy's (a spare account to switch to). An explicit
    // Ask me raises no card at the stop and keeps its stop at the reset until answered.
    let team = team_claude(crate::config::DaemonConfig::for_tests(), 1)
        .await
        .with_second_account();
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    tick(team.rt(), reset - 1).await;
    assert_eq!(team.cards(0).len(), 1);

    tick(team.rt(), reset).await;
    assert!(team.stop(0).is_none());
    assert!(team.cards(0).is_empty());
    assert!(!team.has_turn(0));
    assert!(!team
        .rt()
        .owned
        .terminal_stream
        .notice_records()
        .iter()
        .any(|notice| { notice.message.starts_with("Usage is back on ") }));
}

#[tokio::test]
async fn a_turn_on_another_account_ends_the_stop_and_closes_its_card_with_the_reason() {
    let team = team_claude(crate::config::DaemonConfig::for_tests(), 1)
        .await
        .with_second_account();
    team.hit_the_limit(0).await;
    assert_eq!(team.cards(0).len(), 1, "the stripe asks");

    // The first tick, nothing went on: the stop and its card stay.
    tick(team.rt(), 1).await;
    assert!(team.stop(0).is_some());
    assert_eq!(team.cards(0).len(), 1);

    team.goes_on_on(0, "other-account").await;
    tick(team.rt(), 2).await;

    assert!(
        team.stop(0).is_none(),
        "the agent went on: the stop is over"
    );
    assert!(
        team.cards(0).is_empty(),
        "the card is closed on every client"
    );
    assert!(
        !team
            .rt()
            .owned
            .terminal_stream
            .notice_records()
            .into_iter()
            .any(|notice| notice.message.starts_with("Continued on ")),
        "continued notice stays hidden so work simply goes on"
    );
}

#[tokio::test]
async fn a_turn_on_the_limited_account_ends_the_stop_and_its_card() {
    let team = team_claude(crate::config::DaemonConfig::for_tests(), 1)
        .await
        .with_second_account();
    team.hit_the_limit(0).await;
    let limited = team.stop(0).unwrap().account_profile;

    team.goes_on_on(0, &limited).await;
    tick(team.rt(), 2).await;

    assert!(team.stop(0).is_none());
    assert!(team.cards(0).is_empty());
}

#[tokio::test]
async fn a_turn_on_another_account_that_finished_before_the_tick_ends_the_stop_and_nothing_resumes_later(
) {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    team.finishes_on("other-account").await;

    tick(team.rt(), reset).await;

    assert!(
        team.stop(0).is_none(),
        "the agent went on: the stop is over"
    );
    assert!(team.cards(0).is_empty());
    assert!(
        !team.has_turn(0),
        "the armed resume sent nothing on top of the continuation"
    );
    tick(
        team.rt(),
        reset + super::super::usage_limit_pace::FIRST_ALONE_MS,
    )
    .await;
    assert!(!team.has_turn(0), "and nothing resumes later");
}

#[tokio::test]
async fn a_turn_on_another_account_ends_the_stop_after_a_restart_too() {
    let mut team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    team.finishes_on("other-account").await;

    let after = restarted(&mut team).await;
    tick(&after, reset).await;

    let agent = after
        .owned
        .agent_store
        .get_agent(&team.lanes[0].agent_id)
        .unwrap();
    assert!(agent.usage_limit_stop().is_none());
    let session = after
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    assert!(after
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &team.lanes[0].agent_id)
        .is_none());
}

#[tokio::test]
async fn changing_the_selected_profile_closes_the_stop_before_the_next_turn() {
    let mut team = team(config(UsageLimitResume::Ask), 1).await;
    team.hit_the_limit(0).await;
    let agent_id = team.lanes[0].agent_id.clone();
    let updated = team
        .rt()
        .update_agent_profile(
            &team.session_id,
            &agent_id,
            OWNER,
            None,
            Some("other-account".into()),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(updated.usage_limit_stop().is_none());
    assert!(team.cards(0).is_empty());

    let after = restarted(&mut team).await;
    assert!(after
        .owned
        .agent_store
        .get_agent(&agent_id)
        .unwrap()
        .usage_limit_stop()
        .is_none());
}

#[path = "usage_limit/cards.rs"]
mod cards;

#[tokio::test]
async fn usage_limit_repeating_resume_preserves_the_armed_time() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit_saying(0, "You've hit your usage limit")
        .await;
    let armed = team.stop(0).unwrap();
    team.decide(0, crate::local::UsageLimitStopAction::ResumeWhenBack)
        .await
        .unwrap();
    assert_eq!(team.stop(0), Some(armed.clone()));
    team.decide(0, crate::local::UsageLimitStopAction::Cancel)
        .await
        .unwrap();
    team.decide(0, crate::local::UsageLimitStopAction::ResumeWhenBack)
        .await
        .unwrap();
    assert_eq!(
        team.stop(0).unwrap().state,
        armed.state,
        "cancel then resume must not add another fifteen minutes"
    );
}

#[tokio::test]
async fn usage_limit_armed_task_is_waiting_in_the_shared_room_and_notice() {
    let mut config = config(UsageLimitResume::Automatic);
    config.room_agent_tools = true;
    let team = team(config, 1).await;
    owe_work(&team, 0);
    team.hit_the_limit(0).await;
    let room = team.rt().owned.session_snapshot(&team.session_id).unwrap();
    let task = room
        .agent_tasks()
        .iter()
        .find(|task| task.prompt_id == team.lanes[0].prompt_id)
        .unwrap();
    assert_eq!(task.state, ExecutionState::Waiting);
    assert!(task.owner_action.is_none());
    assert!(task.reason.starts_with("Waiting for usage, resumes at "));
    assert!(team
        .rt()
        .owned
        .terminal_stream
        .notice_records()
        .iter()
        .any(|notice| notice.message.contains("Waiting for usage, resumes at ")));
    assert!(!team
        .rt()
        .owned
        .terminal_stream
        .notice_records()
        .iter()
        .any(|notice| notice.message.contains("Needs your help")));
}

#[tokio::test]
async fn usage_limit_early_recovery_claims_the_armed_stop_after_a_new_meter_read() {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };
    let team = team_claude(config(UsageLimitResume::Automatic), 1).await;
    let registry = &team.rt().owned.provider_account_profiles;
    let profile = registry.create_managed(OWNER, "claude", "Limited").unwrap();
    registry
        .set_default(OWNER, "claude", &profile.profile_id)
        .unwrap();
    crate::test_support::authenticate_provider_account(
        registry,
        OWNER,
        "claude",
        &profile.profile_id,
    )
    .unwrap();
    let now = crate::session::unix_epoch_ms();
    let reset = now + 7_200_000;
    let reading = |state, observed_at_ms| ProviderAccountUsageSnapshot {
        profile_id: profile.profile_id.clone(),
        provider: "claude".into(),
        availability: ProviderAccountUsageAvailability::Partial,
        meters: vec![ProviderAccountUsageMeter {
            meter_id: "weekly".into(),
            label: "Weekly".into(),
            service_id: None,
            kind: ProviderAccountUsageMeterKind::RollingLimit,
            scope: ProviderAccountUsageMeterScope::Account,
            used_percent: None,
            used: None,
            remaining: None,
            total: None,
            unit: None,
            window_duration_minutes: Some(10080),
            resets_at_ms: Some(reset),
            state,
            source: "refresh".into(),
            observed_at_ms,
        }],
        observed_at_ms: Some(observed_at_ms),
        source: "refresh".into(),
        management_url: None,
    };
    registry
        .update_usage(
            OWNER,
            "claude",
            &profile.profile_id,
            reading(ProviderAccountUsageMeterState::Exhausted, now),
        )
        .unwrap();
    team.hit_the_limit_saying(0, "You've hit your usage limit; try again at 3:06 PM")
        .await;
    let stop = team.stop(0).unwrap();
    assert_eq!(stop.state, UsageLimitStopState::Armed { at_ms: reset });
    let observed = crate::session::unix_epoch_ms().max(stop.stopped_at_ms) + 1;
    let agent = team.agent(0);
    assert!(!team
        .rt()
        .owned
        .usage_limit_capacity_is_back(&agent, &stop, observed));
    registry
        .update_usage(
            OWNER,
            "claude",
            &profile.profile_id,
            reading(ProviderAccountUsageMeterState::Healthy, observed),
        )
        .unwrap();
    assert!(team
        .rt()
        .owned
        .usage_limit_capacity_is_back(&agent, &stop, observed));
    assert!(observed < reset);
    let sends = team.rt().tick_usage_limit_stops(observed).await.unwrap();
    assert_eq!(sends.len(), 1, "the reading starts the continuation");
    assert!(
        team.rt()
            .tick_usage_limit_stops(observed)
            .await
            .unwrap()
            .is_empty(),
        "one observation claims only one continuation"
    );
}

/// The account is renewed days before its reset: no stopped agent keeps the old date while it
/// waits its turn behind the others.
#[tokio::test]
async fn an_early_renewal_takes_the_old_date_from_every_stopped_agent_at_once() {
    use crate::account_profile::ProviderAccountUsageMeterState::{Exhausted, Healthy};
    let team = team_claude(config(UsageLimitResume::Automatic), 3).await;
    let registry = &team.rt().owned.provider_account_profiles;
    let profile = registry.create_managed(OWNER, "claude", "Limited").unwrap();
    registry
        .set_default(OWNER, "claude", &profile.profile_id)
        .unwrap();
    crate::test_support::authenticate_provider_account(
        registry,
        OWNER,
        "claude",
        &profile.profile_id,
    )
    .unwrap();
    let now = crate::session::unix_epoch_ms();
    let reset = now + 4 * 24 * 3_600_000;
    let read = |state, resets_at_ms, observed_at_ms| {
        registry
            .update_usage(
                OWNER,
                "claude",
                &profile.profile_id,
                weekly_reading(&profile.profile_id, state, resets_at_ms, observed_at_ms),
            )
            .unwrap();
    };
    read(Exhausted, reset, now);
    for lane in 0..3 {
        team.hit_the_limit(lane).await;
        assert_eq!(
            team.stop(lane).unwrap().state,
            UsageLimitStopState::Armed { at_ms: reset }
        );
    }
    let waited = |team: &Team| {
        super::super::usage_limit_runtime::waited_for_accounts(
            &team.rt().owned.agent_store,
            registry,
            &team.rt().owned.config_projection,
        )
    };
    // The stop names its account as `default`; the meter is read by the account's own id.
    assert_eq!(
        waited(&team),
        std::collections::HashSet::from([("claude".to_string(), profile.profile_id.clone())])
    );

    let renewed = crate::session::unix_epoch_ms() + 1;
    read(Healthy, renewed + 7 * 24 * 3_600_000, renewed);
    let sends = team.rt().tick_usage_limit_stops(renewed).await.unwrap();
    assert_eq!(sends.len(), 1, "the others wait their turn");
    let waiting = (0..3)
        .filter_map(|lane| team.stop(lane))
        .filter(|stop| matches!(stop.state, UsageLimitStopState::Armed { .. }))
        .collect::<Vec<_>>();
    assert_eq!(waiting.len(), 2);
    for stop in waiting {
        assert_eq!(
            stop.state,
            UsageLimitStopState::Armed { at_ms: renewed },
            "a waiting agent no longer shows the old date"
        );
    }
}

fn weekly_reading(
    profile_id: &str,
    state: crate::account_profile::ProviderAccountUsageMeterState,
    resets_at_ms: u64,
    observed_at_ms: u64,
) -> crate::account_profile::ProviderAccountUsageSnapshot {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageSnapshot,
    };
    ProviderAccountUsageSnapshot {
        profile_id: profile_id.to_string(),
        provider: "claude".into(),
        availability: ProviderAccountUsageAvailability::Partial,
        meters: vec![ProviderAccountUsageMeter {
            meter_id: "weekly".into(),
            label: "Weekly".into(),
            service_id: None,
            kind: ProviderAccountUsageMeterKind::RollingLimit,
            scope: ProviderAccountUsageMeterScope::Account,
            used_percent: None,
            used: None,
            remaining: None,
            total: None,
            unit: None,
            window_duration_minutes: Some(10080),
            resets_at_ms: Some(resets_at_ms),
            state,
            source: "refresh".into(),
            observed_at_ms,
        }],
        observed_at_ms: Some(observed_at_ms),
        source: "refresh".into(),
        management_url: None,
    }
}

#[tokio::test]
async fn a_usage_limit_retry_succeeds_while_the_previous_process_takes_time_to_retire() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let stagger = super::super::usage_limit_pace::FIRST_ALONE_MS;
    let at = team.stop(0).unwrap().resumes_at_ms.unwrap();
    let ticked = at.max(stagger);
    tick(team.rt(), ticked).await;
    let first_retry = team
        .rt()
        .owned
        .provider_store
        .get_run_for_agent(&team.session_id, &team.lanes[0].agent_id)
        .expect("the first retry runs");
    let hold = Arc::new(
        team.rt()
            .with_app_side_effect(|app| app.pty_mut().hold_retirement_for_test(first_retry.id()))
            .await
            .expect("the first retry has a managed PTY"),
    );
    let releaser_hold = Arc::clone(&hold);
    let releaser = tokio::spawn(async move {
        releaser_hold.entered().await;
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        releaser_hold.release();
    });

    team.rt()
        .fail_owned_provider_prompt(&team.session_id, first_retry.id(), WEEKLY, true)
        .await
        .unwrap();

    assert!(
        hold.was_entered(),
        "the previous retry retirement hold must be exercised"
    );
    let UsageLimitStopState::Armed { at_ms } = team.stop(0).unwrap().state else {
        panic!("the second retry must be armed after refusal");
    };
    tick(team.rt(), at_ms.max(ticked + stagger)).await;
    assert!(
        matches!(
            team.stop(0).unwrap().state,
            UsageLimitStopState::Resuming { .. }
        ),
        "the next retry must resume without colliding on the retiring PTY target: {:?}",
        team.stop(0)
    );
    let second_retry = team
        .rt()
        .owned
        .provider_store
        .get_run_for_agent(&team.session_id, &team.lanes[0].agent_id)
        .expect("the second retry must launch a fresh provider run");
    assert_ne!(second_retry.id(), first_retry.id());
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), releaser).await;
    hold.release();
    let first_gone = team
        .rt()
        .with_app_side_effect(|app| !app.pty().has_process(first_retry.id()))
        .await;
    assert!(first_gone, "the first retry process must finish retiring");
}

/// Row 1025: an account at its weekly limit until a reset days ahead. The kernel's own usage read
/// of it every few minutes reports the same window used up, and must not be read as the limit
/// lifting: no resume goes to the provider before the reset it stated.
#[tokio::test]
async fn a_usage_read_of_the_same_used_up_window_resumes_nothing_before_the_stated_reset() {
    let team = team_claude(config(UsageLimitResume::Automatic), 1).await;
    let registry = &team.rt().owned.provider_account_profiles;
    let profile = registry.create_managed(OWNER, "claude", "Limited").unwrap();
    registry
        .set_default(OWNER, "claude", &profile.profile_id)
        .unwrap();
    crate::test_support::authenticate_provider_account(
        registry,
        OWNER,
        "claude",
        &profile.profile_id,
    )
    .unwrap();
    // 16:00 UTC two days ahead, in the words of the official CLI's refusal.
    let now = crate::session::unix_epoch_ms();
    let day = (now / 86_400_000 + 2) * 86_400_000;
    let reset = day + 16 * 3_600_000;
    let text = format!(
        "You've hit your weekly limit \u{b7} resets {}, 4pm (UTC)",
        chrono::DateTime::<chrono::Utc>::from_timestamp_millis(reset as i64)
            .unwrap()
            .format("%b %-d")
    );
    team.hit_the_limit_saying(0, &text).await;
    let stop = team.stop(0).expect("the limit stopped the turn");
    assert_eq!(stop.state, UsageLimitStopState::Armed { at_ms: reset });
    // A model refusal schedules the stopped turn and leaves admission open.
    let account = registry.get(OWNER, "claude", &profile.profile_id).unwrap();
    assert_eq!(account.blocked_until("default", now), None);
    assert_eq!(
        account.usage_limit_reset_at_ms(team.agent(0).model(), now),
        Some(reset)
    );
    let watched = crate::session::unix_epoch_ms();
    team.rt().tick_provider_usage_resets(watched).await;
    // The kernel's usage read: Claude's rate_limit_event of a minimal turn on that account.
    let read = |utilization: f64, resets_s: u64| {
        crate::provider::claude_rate_limit_snapshot(&serde_json::json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": if utilization >= 1.0 { "rejected" } else { "allowed" },
                "resetsAt": resets_s, "rateLimitType": "seven_day", "utilization": utilization,
                "overageStatus": "rejected", "isUsingOverage": false,
                "unifiedWindows": { "seven_day": { "utilization": utilization, "resetsAt": resets_s } }
            }
        }))
        .with_reading_source("refresh")
    };
    registry
        .update_usage(
            OWNER,
            "claude",
            &profile.profile_id,
            read(1.0, reset / 1000),
        )
        .unwrap();
    let later = crate::session::unix_epoch_ms() + 10_001;
    let limited = registry.get(OWNER, "claude", &profile.profile_id).unwrap();
    assert_eq!(
        limited.usage_limit_reset_at_ms(team.agent(0).model(), later),
        Some(reset)
    );
    assert!(!team
        .rt()
        .owned
        .usage_limit_capacity_is_back(&team.agent(0), &stop, later));
    team.rt().tick_provider_usage_resets(later).await;
    let stagger = super::super::usage_limit_pace::FIRST_ALONE_MS;
    tick(team.rt(), later + stagger).await;
    assert_eq!(
        team.stop(0).map(|stop| stop.state),
        Some(UsageLimitStopState::Armed { at_ms: reset }),
        "no resume before the stated reset"
    );
    assert!(!team.has_turn(0));

    // A healthy reading lifts the model limit even before the stated reset.
    registry
        .update_usage(
            OWNER,
            "claude",
            &profile.profile_id,
            read(0.02, (reset + 7 * 86_400_000) / 1000),
        )
        .unwrap();
    let back = later + 20_002;
    assert!(team
        .rt()
        .owned
        .usage_limit_capacity_is_back(&team.agent(0), &stop, back));
    team.rt().tick_provider_usage_resets(back).await;
    assert!(
        !team
            .rt()
            .owned
            .terminal_stream
            .notice_records()
            .iter()
            .any(|notice| notice.message.contains("reset:") && notice.message.contains("by itself")),
        "usage reset watch must not post a premature '<account> reset' notice before a try succeeds"
    );
    // Check the scheduler's dispatch before the provider task runs. This fixture has
    // account readings but no running Claude process to keep a prompt active.
    let sends = team.rt().tick_usage_limit_stops(back).await.unwrap();
    assert_eq!(sends.len(), 1);
    assert_eq!(
        team.stop(0).map(|stop| stop.state),
        Some(UsageLimitStopState::Resuming {
            since_ms: back,
            sent: false,
        })
    );
    for send in sends {
        send.await.unwrap();
    }
}

#[tokio::test]
async fn row1047_exhausted_admission_defers_resume_to_stated_reset_instead_of_retrying_every_20s() {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };
    let team = team_claude(config(UsageLimitResume::Automatic), 1).await;
    let registry = &team.rt().owned.provider_account_profiles;
    let profile = registry
        .create_managed(OWNER, "claude", "Copied account 39c34741")
        .unwrap();
    registry
        .set_default(OWNER, "claude", &profile.profile_id)
        .unwrap();
    crate::test_support::authenticate_provider_account(
        registry,
        OWNER,
        "claude",
        &profile.profile_id,
    )
    .unwrap();
    // End the initial turn on a usage limit first, then write the refreshed usage snapshot whose
    // weekly rolling limit and extra-usage spend limit are both exhausted until `stated_reset`.
    team.hit_the_limit(0).await;
    let now = crate::session::unix_epoch_ms();
    let stated_reset = now + 7_200_000;
    let stagger = super::super::usage_limit_pace::FIRST_ALONE_MS;
    registry
        .update_usage(
            OWNER,
            "claude",
            &profile.profile_id,
            ProviderAccountUsageSnapshot {
                profile_id: profile.profile_id.clone(),
                provider: "claude".into(),
                availability: ProviderAccountUsageAvailability::Available,
                meters: vec![
                    ProviderAccountUsageMeter {
                        meter_id: "weekly".into(),
                        label: "Weekly".into(),
                        service_id: None,
                        kind: ProviderAccountUsageMeterKind::RollingLimit,
                        scope: ProviderAccountUsageMeterScope::Account,
                        used_percent: Some(100.0),
                        used: None,
                        remaining: None,
                        total: None,
                        unit: None,
                        window_duration_minutes: Some(10080),
                        resets_at_ms: Some(stated_reset),
                        state: ProviderAccountUsageMeterState::Exhausted,
                        source: "refresh".into(),
                        observed_at_ms: now,
                    },
                    ProviderAccountUsageMeter {
                        meter_id: "extra_usage".into(),
                        label: "Extra usage".into(),
                        service_id: None,
                        kind: ProviderAccountUsageMeterKind::SpendLimit,
                        scope: ProviderAccountUsageMeterScope::Account,
                        used_percent: Some(100.0),
                        used: Some(0.0),
                        remaining: Some(0.0),
                        total: Some(0.0),
                        unit: Some("USD".into()),
                        window_duration_minutes: None,
                        resets_at_ms: None,
                        state: ProviderAccountUsageMeterState::Exhausted,
                        source: "refresh".into(),
                        observed_at_ms: now,
                    },
                ],
                observed_at_ms: Some(now),
                source: "refresh".into(),
                management_url: None,
            },
        )
        .unwrap();

    // Stop armed with an earlier expired time (for example, a 5-hour window reset passed while
    // the weekly meter still blocks admission until `stated_reset`).
    let expired_at = now.saturating_sub(1_000);
    team.put_stop(
        0,
        crate::agent::UsageLimitStop {
            prompt_id: "prompt-expired".into(),
            provider: "claude".into(),
            account_profile: profile.profile_id.clone(),
            account_label: profile.label.clone(),
            stopped_at_ms: now.saturating_sub(60_000),
            resumes_at_ms: Some(expired_at),
            refused: 0,
            state: UsageLimitStopState::Armed { at_ms: expired_at },
        },
    );

    // First tick attempts resume, hits UsageExhausted at admission, and must defer to `stated_reset`.
    tick(team.rt(), now).await;
    assert!(!team.has_turn(0), "exhausted account must not start a turn");
    let after_first = team.stop(0).expect("stop remains armed for stated reset");
    assert_eq!(
        after_first.state,
        UsageLimitStopState::Armed {
            at_ms: stated_reset
        },
        "must wait for the stated reset instead of keeping the expired time: {after_first:?}"
    );
    assert_eq!(after_first.resumes_at_ms, Some(stated_reset));

    // Ticking every 20 s while before `stated_reset` must do zero claims/retries.
    for step in 1..=5 {
        let t = now + step * stagger;
        let handles = team.rt().tick_usage_limit_stops(t).await.unwrap();
        assert!(
            handles.is_empty(),
            "tick +{step}*20s must not retry before stated_reset"
        );
    }

    // Once the meter clears (healthy) and the reset time arrives, the agent resumes cleanly.
    registry
        .update_usage(
            OWNER,
            "claude",
            &profile.profile_id,
            ProviderAccountUsageSnapshot {
                profile_id: profile.profile_id.clone(),
                provider: "claude".into(),
                availability: ProviderAccountUsageAvailability::Available,
                meters: vec![ProviderAccountUsageMeter {
                    meter_id: "weekly".into(),
                    label: "Weekly".into(),
                    service_id: None,
                    kind: ProviderAccountUsageMeterKind::RollingLimit,
                    scope: ProviderAccountUsageMeterScope::Account,
                    used_percent: Some(0.0),
                    used: None,
                    remaining: None,
                    total: None,
                    unit: None,
                    window_duration_minutes: Some(10080),
                    resets_at_ms: Some(stated_reset + 7_200_000),
                    state: ProviderAccountUsageMeterState::Healthy,
                    source: "refresh".into(),
                    observed_at_ms: stated_reset,
                }],
                observed_at_ms: Some(stated_reset),
                source: "refresh".into(),
                management_url: None,
            },
        )
        .unwrap();
    let agent = team.agent(0);
    assert!(
        registry
            .require_authenticated(
                OWNER,
                "claude",
                &profile.profile_id,
                agent.model(),
                "submit prompt",
            )
            .is_ok(),
        "account admission must allow the profile once the weekly meter clears"
    );
    assert!(
        team.rt()
            .claim_resume(&agent, stated_reset, ResumeReason::Due(&after_first))
            .await
            .unwrap()
            .is_some(),
        "scheduler must claim the deferred stop once stated_reset arrives"
    );
    team.rt().end_resume_send(&agent);
}

#[tokio::test]
async fn row1047_exhausted_admission_without_reset_time_backs_off_instead_of_retrying_every_20s() {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };
    let team = team_claude(config(UsageLimitResume::Automatic), 1).await;
    let registry = &team.rt().owned.provider_account_profiles;
    let profile = registry
        .create_managed(OWNER, "claude", "Exhausted no-reset")
        .unwrap();
    registry
        .set_default(OWNER, "claude", &profile.profile_id)
        .unwrap();
    crate::test_support::authenticate_provider_account(
        registry,
        OWNER,
        "claude",
        &profile.profile_id,
    )
    .unwrap();
    team.hit_the_limit(0).await;
    let now = crate::session::unix_epoch_ms();
    let stagger = super::super::usage_limit_pace::FIRST_ALONE_MS;
    registry
        .update_usage(
            OWNER,
            "claude",
            &profile.profile_id,
            ProviderAccountUsageSnapshot {
                profile_id: profile.profile_id.clone(),
                provider: "claude".into(),
                availability: ProviderAccountUsageAvailability::Available,
                meters: vec![
                    ProviderAccountUsageMeter {
                        meter_id: "weekly".into(),
                        label: "Weekly".into(),
                        service_id: None,
                        kind: ProviderAccountUsageMeterKind::RollingLimit,
                        scope: ProviderAccountUsageMeterScope::Account,
                        used_percent: Some(100.0),
                        used: None,
                        remaining: None,
                        total: None,
                        unit: None,
                        window_duration_minutes: Some(10080),
                        resets_at_ms: None,
                        state: ProviderAccountUsageMeterState::Exhausted,
                        source: "refresh".into(),
                        observed_at_ms: now,
                    },
                    ProviderAccountUsageMeter {
                        meter_id: "extra_usage".into(),
                        label: "Extra usage".into(),
                        service_id: None,
                        kind: ProviderAccountUsageMeterKind::SpendLimit,
                        scope: ProviderAccountUsageMeterScope::Account,
                        used_percent: Some(100.0),
                        used: Some(0.0),
                        remaining: Some(0.0),
                        total: Some(0.0),
                        unit: Some("USD".into()),
                        window_duration_minutes: None,
                        resets_at_ms: None,
                        state: ProviderAccountUsageMeterState::Exhausted,
                        source: "refresh".into(),
                        observed_at_ms: now,
                    },
                ],
                observed_at_ms: Some(now),
                source: "refresh".into(),
                management_url: None,
            },
        )
        .unwrap();

    let expired_at = now.saturating_sub(1_000);
    team.put_stop(
        0,
        crate::agent::UsageLimitStop {
            prompt_id: "prompt-no-reset".into(),
            provider: "claude".into(),
            account_profile: profile.profile_id.clone(),
            account_label: profile.label.clone(),
            stopped_at_ms: now.saturating_sub(60_000),
            resumes_at_ms: None,
            refused: 0,
            state: UsageLimitStopState::Armed { at_ms: expired_at },
        },
    );

    tick(team.rt(), now).await;
    let after_first = team.stop(0).expect("stop remains present");
    let UsageLimitStopState::Armed { at_ms } = after_first.state else {
        panic!("expected armed backoff, got: {after_first:?}");
    };
    assert!(
        at_ms >= now + 900_000,
        "must back off by at least 15 minutes when no reset time is stated, got delta {} ms",
        at_ms.saturating_sub(now)
    );
    assert_eq!(after_first.refused, 1);

    let handles = team
        .rt()
        .tick_usage_limit_stops(now + stagger)
        .await
        .unwrap();
    assert!(
        handles.is_empty(),
        "must not retry 20 s later when backed off"
    );
}

#[tokio::test]
async fn row1047_capacity_is_back_stays_false_while_account_has_confirmed_exhaustion() {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };
    let team = team_claude(config(UsageLimitResume::Automatic), 1).await;
    let registry = &team.rt().owned.provider_account_profiles;
    let profile = registry
        .create_managed(OWNER, "claude", "Mixed meters")
        .unwrap();
    registry
        .set_default(OWNER, "claude", &profile.profile_id)
        .unwrap();
    crate::test_support::authenticate_provider_account(
        registry,
        OWNER,
        "claude",
        &profile.profile_id,
    )
    .unwrap();
    let now = crate::session::unix_epoch_ms();
    let reset = now + 7_200_000;
    registry
        .update_usage(
            OWNER,
            "claude",
            &profile.profile_id,
            ProviderAccountUsageSnapshot {
                profile_id: profile.profile_id.clone(),
                provider: "claude".into(),
                availability: ProviderAccountUsageAvailability::Available,
                meters: vec![
                    ProviderAccountUsageMeter {
                        meter_id: "five_hour".into(),
                        label: "5-hour".into(),
                        service_id: None,
                        kind: ProviderAccountUsageMeterKind::RollingLimit,
                        scope: ProviderAccountUsageMeterScope::Account,
                        used_percent: Some(0.0),
                        used: None,
                        remaining: None,
                        total: None,
                        unit: None,
                        window_duration_minutes: Some(300),
                        resets_at_ms: Some(now + 300 * 60_000),
                        state: ProviderAccountUsageMeterState::Healthy,
                        source: "refresh".into(),
                        observed_at_ms: now + 5_000,
                    },
                    ProviderAccountUsageMeter {
                        meter_id: "weekly".into(),
                        label: "Weekly".into(),
                        service_id: None,
                        kind: ProviderAccountUsageMeterKind::RollingLimit,
                        scope: ProviderAccountUsageMeterScope::Account,
                        used_percent: Some(100.0),
                        used: None,
                        remaining: None,
                        total: None,
                        unit: None,
                        window_duration_minutes: Some(10080),
                        resets_at_ms: Some(reset),
                        state: ProviderAccountUsageMeterState::Exhausted,
                        source: "refresh".into(),
                        observed_at_ms: now + 5_000,
                    },
                    ProviderAccountUsageMeter {
                        meter_id: "extra".into(),
                        label: "Extra usage".into(),
                        service_id: None,
                        kind: ProviderAccountUsageMeterKind::SpendLimit,
                        scope: ProviderAccountUsageMeterScope::Account,
                        used_percent: Some(100.0),
                        used: Some(0.0),
                        remaining: Some(0.0),
                        total: Some(0.0),
                        unit: Some("USD".into()),
                        window_duration_minutes: None,
                        resets_at_ms: None,
                        state: ProviderAccountUsageMeterState::Exhausted,
                        source: "refresh".into(),
                        observed_at_ms: now + 5_000,
                    },
                ],
                observed_at_ms: Some(now + 5_000),
                source: "refresh".into(),
                management_url: None,
            },
        )
        .unwrap();
    let stop = crate::agent::UsageLimitStop {
        prompt_id: "p-mixed".into(),
        provider: "claude".into(),
        account_profile: profile.profile_id.clone(),
        account_label: profile.label.clone(),
        stopped_at_ms: now,
        resumes_at_ms: Some(reset),
        refused: 0,
        state: UsageLimitStopState::Armed { at_ms: reset },
    };
    let agent = team.agent(0);
    assert!(
        !team
            .rt()
            .owned
            .usage_limit_capacity_is_back(&agent, &stop, now + 5_000),
        "a healthy 5-hour meter must not override confirmed weekly + extra-usage exhaustion"
    );
}

fn row2979_assert_no_utc_or_z(label: &str, text: &str) {
    assert!(
        !text.contains("UTC") && !text.ends_with('Z') && !text.contains("Z."),
        "{label} must use local time with no UTC/Z: {text:?}"
    );
}

fn row2979_usage_stripes(
    rt: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
) -> Vec<crate::local::PaneStripe> {
    let session = rt.owned.session_store.get_session(session_id).unwrap();
    let agent = rt.owned.agent_store.get_agent(agent_id).unwrap();
    crate::runtime::pane_feed_stripes::stripes(&session, &agent, &[])
        .into_iter()
        .filter(|stripe| stripe.id.starts_with("usage-limit:"))
        .collect()
}

async fn row2979_outline_turns(
    rt: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
) -> Vec<crate::local::SessionHistoryOutlineTurn> {
    let crate::local::LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
        crate::runtime::history_requests::execute_session_history_outline_request(
            rt.owned.operational_history_store.clone(),
            crate::local::GetSessionHistoryOutlineRequest {
                session_id: session_id.to_string(),
                agent_ids: Some(vec![agent_id.to_string()]),
                latest_prompt_count: Some(16),
                after_sequence: None,
                include_prefetched_content: false,
                cursor: None,
            },
        )
        .await
        .expect("session history outline should load")
    else {
        panic!("expected SessionHistoryOutline");
    };
    agents
        .into_iter()
        .find(|agent| agent.agent_id == agent_id)
        .map(|agent| agent.turns)
        .unwrap_or_default()
}

#[tokio::test]
async fn row2979_still_limited_at_resume_never_says_back_or_utc_and_hides_resume_banner() {
    let mut cfg = config(UsageLimitResume::Automatic);
    cfg.room_agent_tools = true;
    let team = team(cfg, 1).await;
    assert!(team.rt().owned.record_owner_time_zone("Europe/Madrid"));
    owe_work(&team, 0);
    team.hit_the_limit(0).await;

    // 1. Initial limit: no UTC/Z and no premature "back" in task wait, notices, or failed turn line.
    let task = team
        .rt()
        .owned
        .durable_state_store
        .agent_turn_task(
            &team.session_id,
            &team.lanes[0].agent_id,
            &team.lanes[0].prompt_id,
        )
        .unwrap()
        .expect("blocked task exists");
    let wait = team
        .rt()
        .owned
        .task_usage_wait(&task)
        .expect("armed task has usage wait");
    row2979_assert_no_utc_or_z("armed task_usage_wait", &wait);
    assert!(
        !wait.to_ascii_lowercase().contains("back"),
        "armed task_usage_wait must not say back: {wait:?}"
    );
    for notice in team.rt().owned.terminal_stream.notice_records() {
        row2979_assert_no_utc_or_z("notice", &notice.message);
        assert!(
            !notice
                .message
                .to_ascii_lowercase()
                .contains("usage is back"),
            "notice must not say usage is back: {:?}",
            notice.message
        );
    }
    for line in team.failed_turn_lines(0) {
        if let Some((_, suffix)) = line.split_once("Resumes automatically at ") {
            row2979_assert_no_utc_or_z("failed turn resume suffix", suffix);
        }
    }

    // 2. Armed stop becomes due (before any try succeeds): stripe & task wait must NOT say "Usage is back".
    let due = crate::session::unix_epoch_ms().saturating_sub(1_000);
    let mut due_stop = team.stop(0).expect("stop exists");
    due_stop.state = UsageLimitStopState::Armed { at_ms: due };
    team.put_stop(0, due_stop);
    let stripes = row2979_usage_stripes(team.rt(), &team.session_id, &team.lanes[0].agent_id);
    assert_eq!(stripes.len(), 1);
    assert!(
        !stripes[0].text.to_ascii_lowercase().contains("back"),
        "due pane stripe must not claim usage is back before a try succeeds: {:?}",
        stripes[0].text
    );
    let due_wait = team
        .rt()
        .owned
        .task_usage_wait(&task)
        .expect("due task has usage wait");
    assert!(
        !due_wait.to_ascii_lowercase().contains("back"),
        "due task_usage_wait must not claim usage is back before a try succeeds: {due_wait:?}"
    );
    // An expired past resumes_at_ms on Asking/Declined must not leak as a stale stripe timestamp.
    for state in [UsageLimitStopState::Asking, UsageLimitStopState::Declined] {
        let mut expired = team.stop(0).expect("stop exists");
        expired.resumes_at_ms = Some(due);
        expired.state = state;
        team.put_stop(0, expired);
        let expired_stripes =
            row2979_usage_stripes(team.rt(), &team.session_id, &team.lanes[0].agent_id);
        assert_eq!(expired_stripes.len(), 1);
        assert_eq!(
            expired_stripes[0].at_ms, None,
            "expired resumes_at_ms on non-Armed stop must not leak past at_ms"
        );
    }

    // 3. Fire the retry on a plain (non-task) conversation and have the provider refuse again:
    //    neither the prompt sent to the agent nor SessionHistoryOutline may claim usage is back/reset.
    let retry_team = self::team(config(UsageLimitResume::Automatic), 1).await;
    assert!(retry_team
        .rt()
        .owned
        .record_owner_time_zone("Europe/Madrid"));
    retry_team.hit_the_limit(0).await;
    let reset = retry_team.stop(0).unwrap().resumes_at_ms.unwrap();
    tick(retry_team.rt(), reset).await;
    let session = retry_team
        .rt()
        .owned
        .session_store
        .get_session(&retry_team.session_id)
        .unwrap();
    let active = retry_team
        .rt()
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &retry_team.lanes[0].agent_id)
        .expect("retry prompt is running");
    assert!(
        !active.prompt().to_ascii_lowercase().contains("has reset")
            && !active
                .prompt()
                .to_ascii_lowercase()
                .contains("usage is back"),
        "agent resume prompt must describe a new try, not claim reset/back: {:?}",
        active.prompt()
    );
    retry_team.the_provider_still_refuses(0).await;

    let turns = row2979_outline_turns(
        retry_team.rt(),
        &retry_team.session_id,
        &retry_team.lanes[0].agent_id,
    )
    .await;
    let resume_turn = turns
        .iter()
        .find(|turn| {
            turn.prompt_id
                .as_deref()
                .is_some_and(crate::session::is_usage_resume_prompt_id)
        })
        .expect("usage-resume turn exists in outline");
    assert_eq!(
        resume_turn.user_prompt.entry.text, "",
        "usage-resume turn must not show 'Usage is back, work goes on' in SessionHistoryOutline (web or CLI)"
    );
    for notice in retry_team.rt().owned.terminal_stream.notice_records() {
        row2979_assert_no_utc_or_z("retry notice", &notice.message);
        assert!(
            !notice
                .message
                .to_ascii_lowercase()
                .contains("usage is back"),
            "retry notice must not say usage is back: {:?}",
            notice.message
        );
    }

    // 4. Ask me interaction card: no "back at", no UTC/Z, and no "Usage is back" before a try succeeds.
    let ask_team = team_claude(config(UsageLimitResume::Ask), 1)
        .await
        .with_second_account();
    assert!(ask_team.rt().owned.record_owner_time_zone("Europe/Madrid"));
    ask_team.hit_the_limit(0).await;
    ask_team.make_reset_due(0);
    tick(ask_team.rt(), crate::session::unix_epoch_ms()).await;
    let ask_session = ask_team
        .rt()
        .owned
        .session_store
        .get_session(&ask_team.session_id)
        .unwrap();
    for card in ask_session.active_interactions() {
        row2979_assert_no_utc_or_z("ask card message", card.message());
        assert!(
            !card
                .title()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .contains("back")
                && !card.message().to_ascii_lowercase().contains("back"),
            "ask card must not say 'back' before a try succeeds: title={:?} msg={:?}",
            card.title(),
            card.message()
        );
    }
}

#[tokio::test]
async fn row2979_really_back_clears_stop_and_hides_resume_banner_keeping_answer() {
    let team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    tick(team.rt(), reset).await;

    let live = team
        .rt()
        .owned
        .provider_store
        .get_run_for_agent(&team.session_id, &team.lanes[0].agent_id)
        .expect("resume run started");
    let session = team
        .rt()
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    let active_id = team
        .rt()
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &team.lanes[0].agent_id)
        .expect("resume prompt active")
        .id()
        .to_string();
    // While the retry is still in flight, the stripe says "Trying again", never "Usage is back".
    for stripe in row2979_usage_stripes(team.rt(), &team.session_id, &team.lanes[0].agent_id) {
        assert!(
            !stripe.text.to_ascii_lowercase().contains("back"),
            "in-flight retry stripe must not claim usage is back: {:?}",
            stripe.text
        );
    }
    team.rt()
        .apply_owned_structured_output_batch(
            &team.session_id,
            live.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: None,
                    bytes: b"Finished the review.".to_vec(),
                }],
                prompt_completed: true,
                ..Default::default()
            },
        )
        .await
        .expect("resume turn completes");
    if team.has_turn(0) {
        finish_the_turn(&team, team.rt(), reset + 30_000);
    }
    tick(team.rt(), reset + 60_000).await;

    assert!(team.stop(0).is_none(), "stop clears once the try succeeds");
    assert!(
        row2979_usage_stripes(team.rt(), &team.session_id, &team.lanes[0].agent_id).is_empty(),
        "no usage-limit stripe remains after recovery"
    );
    let turns = row2979_outline_turns(team.rt(), &team.session_id, &team.lanes[0].agent_id).await;
    let resume_turn = turns
        .iter()
        .find(|turn| turn.prompt_id.as_deref() == Some(active_id.as_str()))
        .expect("completed usage-resume turn exists");
    assert_eq!(
        resume_turn.user_prompt.entry.text, "",
        "completed usage-resume turn must not show 'Usage is back, work goes on'"
    );
    assert_eq!(
        resume_turn
            .summary
            .as_ref()
            .map(|entry| entry.entry.text.as_str()),
        Some("Finished the review.")
    );
}

#[tokio::test]
async fn row2979_two_agents_on_one_account_never_claim_back_or_utc_while_staggered_or_retrying() {
    let team = team(config(UsageLimitResume::Automatic), 2).await;
    assert!(team.rt().owned.record_owner_time_zone("Europe/Madrid"));
    for lane in 0..2 {
        team.hit_the_limit(lane).await;
    }
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();
    // Move both due at once so lane 0 starts while lane 1 waits paced behind it.
    tick(team.rt(), reset).await;
    let due = crate::session::unix_epoch_ms().saturating_sub(1_000);
    for lane in 0..2 {
        if let Some(mut stop) = team.stop(lane) {
            if matches!(stop.state, UsageLimitStopState::Armed { .. }) {
                stop.state = UsageLimitStopState::Armed { at_ms: due };
                team.put_stop(lane, stop);
            }
        }
        for stripe in row2979_usage_stripes(team.rt(), &team.session_id, &team.lanes[lane].agent_id)
        {
            row2979_assert_no_utc_or_z("two-agent stripe", &stripe.text);
            assert!(
                !stripe.text.to_ascii_lowercase().contains("back"),
                "lane {lane} stripe must not claim usage is back: {:?}",
                stripe.text
            );
        }
    }
    // The running lane is still limited; neither lane's outline or notices may say "Usage is back" or UTC.
    let running_lane = (0..2)
        .find(|&lane| team.has_turn(lane))
        .expect("one lane running");
    team.the_provider_still_refuses(running_lane).await;
    for lane in 0..2 {
        for turn in
            row2979_outline_turns(team.rt(), &team.session_id, &team.lanes[lane].agent_id).await
        {
            assert!(
                !turn
                    .user_prompt
                    .entry
                    .text
                    .to_ascii_lowercase()
                    .contains("usage is back"),
                "lane {lane} outline must not show 'Usage is back': {:?}",
                turn.user_prompt.entry.text
            );
        }
    }
    for notice in team.rt().owned.terminal_stream.notice_records() {
        row2979_assert_no_utc_or_z("two-agent notice", &notice.message);
        assert!(
            !notice
                .message
                .to_ascii_lowercase()
                .contains("usage is back"),
            "two-agent notice must not say usage is back: {:?}",
            notice.message
        );
    }
}

#[tokio::test]
async fn row2979_restart_in_between_keeps_no_back_no_utc_and_no_resume_banner() {
    let mut team = team(config(UsageLimitResume::Automatic), 1).await;
    team.hit_the_limit(0).await;
    let reset = team.stop(0).unwrap().resumes_at_ms.unwrap();

    let after = restarted(&mut team).await;
    let due = crate::session::unix_epoch_ms().saturating_sub(1_000);
    after
        .owned
        .agent_store
        .change_usage_limit_stop(&team.lanes[0].agent_id, |stop| {
            let mut stop = stop.cloned()?;
            stop.state = UsageLimitStopState::Armed { at_ms: due };
            Some(Some(stop))
        })
        .unwrap();
    for stripe in row2979_usage_stripes(&after, &team.session_id, &team.lanes[0].agent_id) {
        row2979_assert_no_utc_or_z("post-restart stripe", &stripe.text);
        assert!(
            !stripe.text.to_ascii_lowercase().contains("back"),
            "post-restart due stripe must not say usage is back: {:?}",
            stripe.text
        );
    }
    tick(&after, reset.max(crate::session::unix_epoch_ms())).await;
    let after_session = after
        .owned
        .session_store
        .get_session(&team.session_id)
        .unwrap();
    let after_active = after
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&after_session, &team.lanes[0].agent_id)
        .expect("post-restart retry prompt is running");
    assert!(
        !after_active
            .prompt()
            .to_ascii_lowercase()
            .contains("has reset")
            && !after_active
                .prompt()
                .to_ascii_lowercase()
                .contains("usage is back"),
        "post-restart agent resume prompt must describe a new try, not claim reset/back: {:?}",
        after_active.prompt()
    );
    let turns = row2979_outline_turns(&after, &team.session_id, &team.lanes[0].agent_id).await;
    let resume_turn = turns
        .iter()
        .find(|turn| {
            turn.prompt_id
                .as_deref()
                .is_some_and(crate::session::is_usage_resume_prompt_id)
        })
        .expect("post-restart usage-resume turn exists");
    assert_eq!(
        resume_turn.user_prompt.entry.text, "",
        "post-restart usage-resume turn must not show 'Usage is back, work goes on'"
    );
    for notice in after.owned.terminal_stream.notice_records() {
        row2979_assert_no_utc_or_z("post-restart notice", &notice.message);
        assert!(
            !notice
                .message
                .to_ascii_lowercase()
                .contains("usage is back"),
            "post-restart notice must not say usage is back: {:?}",
            notice.message
        );
    }
}

#[tokio::test]
async fn usage_limit_wait_and_notice_write_utc_when_owner_time_zone_is_absent() {
    let mut cfg = config(UsageLimitResume::Automatic);
    cfg.room_agent_tools = true;
    let team = team(cfg, 1).await;
    owe_work(&team, 0);
    team.hit_the_limit(0).await;

    let UsageLimitStopState::Armed { at_ms } = team.stop(0).expect("stop exists").state else {
        panic!("expected armed usage-limit stop");
    };
    let expected_utc = crate::runtime::state::usage_limit_runtime::clock(at_ms, None);
    assert!(
        expected_utc.ends_with(" UTC"),
        "clock without owner time zone must end with UTC: {expected_utc:?}"
    );

    let task = team
        .rt()
        .owned
        .durable_state_store
        .agent_turn_task(
            &team.session_id,
            &team.lanes[0].agent_id,
            &team.lanes[0].prompt_id,
        )
        .unwrap()
        .expect("blocked task exists");
    let wait = team
        .rt()
        .owned
        .task_usage_wait(&task)
        .expect("armed task has usage wait");
    assert_eq!(
        wait,
        format!("Waiting for usage, resumes at {expected_utc}"),
        "task_usage_wait without owner time zone must write UTC: {wait:?}"
    );

    let notices = team.rt().owned.terminal_stream.notice_records();
    assert!(
        notices.iter().any(|notice| {
            notice.message.starts_with("Usage is over on ")
                && notice
                    .message
                    .ends_with(&format!(". Goes on at {expected_utc}."))
        }),
        "usage-limit notice without owner time zone must write UTC (expected `. Goes on at {expected_utc}.`): {:?}",
        notices.iter().map(|n| &n.message).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn row2448_usage_limit_stop_holds_queued_followup_prompt() {
    let mut cfg = config(UsageLimitResume::Ask);
    cfg.room_agent_tools = true;
    let team = team(cfg, 1).await;
    let agent_id = team.lanes[0].agent_id.clone();
    let session_id = team.session_id.clone();

    // Queue a follow-up prompt while the active turn is still running.
    let attachment_id = team
        .rt()
        .owned
        .attachment_store
        .list_session_attachment_ids(&session_id)
        .into_iter()
        .next()
        .expect("team attachment exists");
    let followup = crate::session::PromptQueueItem::new(
        "queued-behind-usage-limit",
        &attachment_id,
        &agent_id,
        "queued follow-up behind 429",
        crate::session::PromptStatus::Queued,
    );
    team.rt()
        .with_app_side_effect(|app| {
            app.prompt_owner_submit_prepared_prompt(&session_id, followup, true)
        })
        .await
        .expect("queue follow-up prompt");

    // Active turn fails with a usage-limit 429 (Ask mode).
    team.hit_the_limit(0).await;

    assert!(
        matches!(
            team.stop(0).as_ref().map(|stop| &stop.state),
            Some(UsageLimitStopState::Asking)
        ),
        "usage-limit stop must stay Asking rather than being wiped by promoting the queued prompt: {:?}",
        team.stop(0)
    );
    let snap = team
        .rt()
        .session_snapshot(&session_id)
        .await
        .expect("snapshot after usage limit");
    assert!(
        snap.active_prompt_for_agent(&agent_id).is_none(),
        "queued follow-up must not start as active prompt while usage-limit stop is Asking"
    );
    assert_eq!(
        snap.queued_prompts_for_agent(&agent_id)
            .map_or(0, |queued| queued.len()),
        1,
        "queued follow-up must remain queued behind the usage-limit stop"
    );
    assert_eq!(
        snap.agent_live_status(&agent_id),
        crate::session::AgentLiveStatus::Inactive,
        "Asking usage-limit stop with queued follow-up must not project Working or Waiting"
    );

    // Owner declines ("Not now") -> must succeed and leave the stop Declined without starting the queue.
    let declined = team
        .decide(0, crate::local::UsageLimitStopAction::NotNow)
        .await
        .expect("not_now must succeed when usage-limit stop is Asking");
    assert!(
        matches!(
            declined.usage_limit_stop().map(|stop| &stop.state),
            Some(UsageLimitStopState::Declined)
        ),
        "not_now must transition stop to Declined: {:?}",
        declined.usage_limit_stop()
    );

    // Direct queue promotion paths (`advance_next_queued_prompt` / `advance_next_queued_prompt_dispatch`)
    // must also keep the queued prompt held while `usage_limit_wait().is_some()`.
    let promoted = team
        .rt()
        .with_app_side_effect(|app| app.advance_next_queued_prompt(&session_id, &agent_id))
        .await
        .expect("advance_next_queued_prompt should not error while held");
    assert!(
        promoted.is_none(),
        "advance_next_queued_prompt must hold queued prompts while usage_limit_wait is active: {promoted:?}"
    );

    // Owner later chooses ResumeWhenBack -> arms the stop; when the resume window opens,
    // `tick_usage_limit_stops` MUST claim and start the resume turn even though the follow-up
    // prompt is still held in the queue (no deadlock).
    let armed = team
        .decide(0, crate::local::UsageLimitStopAction::ResumeWhenBack)
        .await
        .expect("resume_when_back must arm the Declined stop");
    let due_at = match armed.usage_limit_stop().map(|stop| &stop.state) {
        Some(UsageLimitStopState::Armed { at_ms }) => *at_ms,
        other => panic!("expected Armed stop after resume_when_back, got {other:?}"),
    };
    let sends = team
        .rt()
        .tick_usage_limit_stops(due_at.saturating_add(1))
        .await
        .expect("tick_usage_limit_stops must not error");
    assert_eq!(
        sends.len(),
        1,
        "due Armed stop with a held queued follow-up must claim and spawn resume instead of deadlocking"
    );
    for send in sends {
        send.await.expect("resume send task must finish");
    }
    let after_resume = team
        .rt()
        .owned
        .session_snapshot(&session_id)
        .expect("session snapshot after resume");
    assert!(
        after_resume.active_prompt_for_agent(&agent_id).is_some(),
        "usage-limit resume turn must start ahead of the held queued follow-up"
    );
    assert_eq!(
        after_resume
            .queued_prompts_for_agent(&agent_id)
            .map_or(0, |queued| queued.len()),
        1,
        "held follow-up stays queued behind the resumed turn until that turn finishes"
    );
}

#[tokio::test]
async fn row2448_usage_limit_continue_on_starts_resume_ahead_of_held_queued_prompt() {
    let team = team(config(UsageLimitResume::Ask), 1).await;
    let session_id = team.session_id.clone();
    let agent_id = team.lanes[0].agent_id.clone();

    let attachment_id = team
        .rt()
        .owned
        .attachment_store
        .list_session_attachment_ids(&session_id)
        .into_iter()
        .next()
        .expect("team attachment exists");
    let followup = crate::session::PromptQueueItem::new(
        "queued-behind-usage-limit-continue-on",
        &attachment_id,
        &agent_id,
        "queued follow-up behind 429",
        crate::session::PromptStatus::Queued,
    );
    team.rt()
        .with_app_side_effect(|app| {
            app.prompt_owner_submit_prepared_prompt(&session_id, followup, true)
        })
        .await
        .expect("queue follow-up prompt");

    team.hit_the_limit(0).await;
    assert!(matches!(
        team.stop(0).as_ref().map(|stop| &stop.state),
        Some(UsageLimitStopState::Asking)
    ));

    let moved = team
        .decide(
            0,
            crate::local::UsageLimitStopAction::ContinueOn {
                account_profile: "backup-account".to_string(),
            },
        )
        .await
        .expect("continue_on must succeed when a follow-up prompt is held in the queue");
    assert_eq!(moved.provider_account_profile(), "backup-account");
    let_senders_run().await;

    let snap = team
        .rt()
        .owned
        .session_snapshot(&session_id)
        .expect("session snapshot after continue_on");
    let active = snap
        .active_prompt_for_agent(&agent_id)
        .expect("continue_on must start the resumed turn as active");
    assert!(
        crate::session::is_usage_resume_prompt_id(active.id()),
        "continue_on must start the usage-resume turn ahead of the held follow-up, got active prompt {}",
        active.id()
    );
    let queued = snap
        .queued_prompts_for_agent(&agent_id)
        .expect("held follow-up stays queued");
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].prompt(), "queued follow-up behind 429");
}
