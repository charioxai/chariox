//! Per-turn substitutes: a turn whose provider fails reruns on the agent's next
//! substitute, and the next turn starts on the agent's configured profile.

use super::*;
use crate::app::DaemonAppUpperExt as _;
use crate::provider::{ProviderRunState, ProviderRunTermination, TurnSubstitute};

// The deterministic dev-stub provider launches a local `cat` process, so the
// substitute's real launch path runs without provider credentials.
const PRIMARY_MODEL: &str = "primary-model";
const SUBSTITUTE_A: &str = "substitute-a";
const SUBSTITUTE_B: &str = "substitute-b";
const SERVER_OVERLOADED: &str =
    "Provider prompt dispatch failed: Codex error [server_overloaded]: \
     Selected model is at capacity. Please try a different model.";

pub(super) struct FailingTurn {
    pub(super) runtime: KernelRuntimeState,
    pub(super) session_id: String,
    pub(super) agent_id: String,
    pub(super) failed_run_id: String,
    pub(super) prompt_id: String,
    pub(super) worktree: TurnWorktree,
}

/// The worktree a turn runs in, removed when the test ends. A test that
/// restarts the kernel keeps it across the restart.
pub(super) struct TurnWorktree(std::path::PathBuf);

impl std::ops::Deref for TurnWorktree {
    type Target = std::path::Path;

    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TurnWorktree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl FailingTurn {
    pub(super) fn active_prompt(&self) -> Option<crate::session::PromptQueueItem> {
        let session = self
            .runtime
            .owned
            .session_store
            .get_session(&self.session_id)
            .unwrap();
        self.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &self.agent_id)
    }

    /// The failed run works in the test's worktree, as a provider run does.
    pub(super) async fn run_in_worktree(&self) {
        let run = self
            .live_run()
            .expect("the failing run is live")
            .with_working_directory_for_test(self.worktree.to_path_buf());
        self.runtime
            .with_app_side_effect(move |app| {
                app.providers_mut().insert_run_for_test(run);
                Ok::<_, crate::error::DaemonError>(())
            })
            .await
            .unwrap();
    }

    pub(super) fn live_run(&self) -> Option<crate::provider::RuntimeProviderRun> {
        self.runtime
            .owned
            .provider_store
            .get_run_for_agent(&self.session_id, &self.agent_id)
    }

    pub(super) fn notices(&self) -> Vec<String> {
        self.runtime
            .owned
            .terminal_stream
            .notice_records()
            .into_iter()
            .map(|notice| notice.message)
            .collect()
    }

    pub(super) fn rerun_notices(&self) -> Vec<String> {
        self.notices()
            .into_iter()
            .filter(|notice| notice.starts_with("This turn runs on "))
            .collect()
    }

    pub(super) async fn fail_run(&self, provider_run_id: &str, message: &str) {
        self.runtime
            .fail_owned_provider_prompt(&self.session_id, provider_run_id, message, true)
            .await
            .expect("provider failure should settle or rerun the turn");
    }

    /// The turn is still the same active prompt, now delivered to a live
    /// substitute run, on substitute `substitute_index` of the current list,
    /// that serves only it.
    fn assert_rerun_on(&self, substitute_index: usize, model: &str) -> String {
        let prompt = self
            .active_prompt()
            .expect("a rerun keeps the failed turn active");
        assert_eq!(prompt.id(), self.prompt_id, "the same turn is rerun");
        let run = self.live_run().expect("the substitute run is live");
        assert_eq!(run.model(), model);
        let agent = self
            .runtime
            .owned
            .agent_store
            .get_agent(&self.agent_id)
            .unwrap();
        let turn = run.turn_substitute().expect("the run is a substitute's");
        assert_eq!(turn.prompt_id, TurnSubstitute::turn_of(&prompt));
        assert!(turn.serves(&prompt));
        assert_eq!(
            turn.tried.last(),
            agent.substitutes().get(substitute_index),
            "the run is on substitute {substitute_index}"
        );
        assert_eq!(prompt.durable_delivery_provider_run_id(), Some(run.id()));
        // A fast provider can already have acknowledged delivery. Assert the
        // exact durable admission transition for this prompt, independently of
        // how quickly its live phase advances after the dispatch is scheduled.
        self.runtime
            .owned
            .durable_state_store
            .load_events_after(0)
            .unwrap()
            .into_iter()
            .filter(|event| {
                event.kind == crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND
            })
            .filter_map(|event| {
                let mut payload: crate::durable_prompt_state::DurablePromptStateEventPayload =
                    serde_json::from_value(event.payload).unwrap();
                payload.restore_private_states();
                (payload.session_id == self.session_id && payload.agent_id == self.agent_id)
                    .then_some(payload.active_prompt)
                    .flatten()
            })
            // Same-turn retries keep the prompt ID. Match this substitute run
            // so an earlier attempt cannot satisfy its dispatch admission.
            .find(|admission| {
                admission.id() == prompt.id()
                    && admission.durable_delivery_phase()
                        == Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
                    && admission.durable_delivery_provider_run_id() == Some(run.id())
            })
            .expect("the substitute must have a durable normal-dispatch admission");
        assert_eq!(agent.provider(), "dev-stub");
        assert_eq!(
            agent.model(),
            Some(PRIMARY_MODEL),
            "a substitute never becomes the agent's profile"
        );
        run.id().to_string()
    }

    fn record_history(&self, provider_run_id: Option<&str>, text: &str) {
        let entry = match provider_run_id {
            Some(provider_run_id) => crate::history::SessionHistoryEntry::provider_output(
                &self.session_id,
                provider_run_id,
                Some(&self.agent_id),
                crate::terminal::TerminalOutputKind::ProviderOutput,
                None,
                text,
            ),
            None => crate::history::SessionHistoryEntry::user_prompt(
                &self.session_id,
                "substitute-test",
                &self.agent_id,
                text,
            ),
        };
        self.runtime
            .owned
            .append_operational_history_entry(&entry, None, None, None);
    }

    pub(super) fn provider_inputs(&self, provider_run_id: &str) -> String {
        self.runtime
            .owned
            .terminal_stream
            .input_records()
            .into_iter()
            .filter(|record| record.provider_run_id == provider_run_id)
            .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
            .collect()
    }

    pub(super) fn assert_turn_failed(&self) {
        assert!(self.active_prompt().is_none(), "the turn must fail");
        let settlement = self
            .runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&self.session_id, &self.agent_id, &self.prompt_id)
            .unwrap()
            .expect("the failed turn has durable settlement history");
        assert_eq!(
            settlement
                .metadata
                .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
                .and_then(serde_json::Value::as_str),
            Some("failed")
        );
    }
}

pub(super) async fn failing_turn(substitutes: &[(&str, &str, Option<&str>)]) -> FailingTurn {
    failing_turn_with(
        substitutes,
        false,
        "dev-stub",
        crate::config::DaemonConfig::for_tests(),
    )
    .await
}

/// A turn on a `provider` run the test drives by hand, without a substitute.
pub(super) async fn failing_turn_on(provider: &str) -> FailingTurn {
    failing_turn_with(
        &[],
        false,
        provider,
        crate::config::DaemonConfig::for_tests(),
    )
    .await
}

/// `failing_turn_on` in a Room whose agents have the Room agent tools, so the turn is an
/// admitted agent task and every dispatch of it revalidates that task.
pub(super) async fn failing_task_turn_on(provider: &str) -> FailingTurn {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    failing_turn_with(&[], false, provider, config).await
}

/// An agent on `provider` and `PRIMARY_MODEL` with `substitutes` (provider,
/// model, account), whose active turn — a workflow node's when `workflow` —
/// runs on a provider run the test drives by hand.
async fn failing_turn_with(
    substitutes: &[(&str, &str, Option<&str>)],
    workflow: bool,
    provider: &str,
    config: crate::config::DaemonConfig,
) -> FailingTurn {
    let worktree = crate::test_support::test_workspace_root().join(format!(
        "chariox-turn-substitute-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&worktree).unwrap();
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            worktree.to_string_lossy(),
            worktree.to_string_lossy(),
        ))
        .expect("session should be created");
    let (session_id, agent_id) = (session.id().to_string(), agent.id().to_string());
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    for (provider, model, account) in substitutes {
        runtime
            .owned
            .agent_store
            .add_agent_substitute(
                &agent_id,
                crate::agent::AgentSubstituteProfile::new(*provider, *model, None)
                    .with_account_profile(account.map(str::to_string)),
            )
            .expect("configured substitute");
    }
    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &agent_id,
            provider,
            Some(PRIMARY_MODEL.to_string()),
            None,
            None,
            crate::provider::ProviderResumeState::default(),
        )
        .unwrap();
    let request = crate::provider::LaunchProviderRequest::new(
        &session_id,
        provider,
        provider,
        "default",
        PRIMARY_MODEL,
    )
    .with_agent_id(&agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        "failed-run",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-primary".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-primary-runtime".to_string()),
        },
    );
    run.mark_running();
    runtime
        .with_app_side_effect(|app| {
            app.providers_mut().insert_run_for_test(run.clone());
            app.sessions_mut()
                .set_active_provider_run(&session_id, Some(run.id().to_string()))?;
            let attachment = crate::app::KernelSessionService::new(app).attach(
                crate::attachment::AttachRequest::new(
                    &session_id,
                    "substitute-test",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ),
            )?;
            let mut prompt = crate::session::PromptQueueItem::new(
                "failed-prompt",
                attachment.id(),
                &agent_id,
                "review this change",
                crate::session::PromptStatus::Queued,
            );
            if workflow {
                let definition = app.sessions_mut().create_workflow(&session_id, None)?;
                let node = app.sessions_mut().add_workflow_node(
                    &session_id,
                    definition.id(),
                    &agent_id,
                )?;
                let endpoint = app.sessions_mut().create_workflow_endpoint(
                    &session_id,
                    definition.id(),
                    node.id(),
                    None,
                )?;
                let workflow_run = app.sessions_mut().invoke_workflow_endpoint(
                    &session_id,
                    definition.id(),
                    endpoint.id(),
                    Some("review this change".to_string()),
                )?;
                prompt = prompt
                    .with_workflow_context(workflow_run.id(), workflow_run.node_runs()[0].id());
            }
            app.prompt_owner_submit_prepared_prompt(&session_id, prompt, false)
        })
        .await
        .unwrap();
    let mut turn = FailingTurn {
        runtime,
        session_id,
        agent_id,
        failed_run_id: run.id().to_string(),
        prompt_id: String::new(),
        worktree: TurnWorktree(worktree),
    };
    // Submission allocates the canonical active prompt id.
    turn.prompt_id = turn
        .active_prompt()
        .expect("the turn should be active")
        .id()
        .to_string();
    turn
}

#[tokio::test]
async fn codex_server_overloaded_reruns_the_turn_on_the_first_substitute() {
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;

    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;

    turn.assert_rerun_on(0, SUBSTITUTE_A);
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&turn.failed_run_id)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
    assert_eq!(
        turn.rerun_notices(),
        vec![format!(
            "This turn runs on {SUBSTITUTE_A} because {PRIMARY_MODEL} failed: \
             Selected model is at capacity. Please try a different model."
        )]
    );
    let failure_outputs = turn
        .runtime
        .owned
        .terminal_stream
        .output_records()
        .into_iter()
        .filter(|record| {
            record.provider_run_id == turn.failed_run_id
                && record.kind == crate::terminal::TerminalOutputKind::ProviderError
        })
        .count();
    assert_eq!(failure_outputs, 1, "the failed attempt stays visible once");
}

#[tokio::test]
async fn provider_crash_mid_turn_reruns_the_turn_on_the_substitute() {
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;

    turn.runtime
        .settle_unexpected_provider_run_exit(
            &turn.session_id,
            &turn.failed_run_id,
            &turn.agent_id,
            ProviderRunTermination::process_exit(1, crate::session::unix_epoch_ms()),
        )
        .await
        .expect("an unexpected exit should rerun the turn");

    turn.assert_rerun_on(0, SUBSTITUTE_A);
    assert_eq!(
        turn.rerun_notices(),
        vec![format!(
            "This turn runs on {SUBSTITUTE_A} because {PRIMARY_MODEL} failed: \
             Provider CLI exited with status 1."
        )]
    );
}

#[tokio::test]
async fn a_failing_substitute_hands_the_same_turn_to_the_next_one() {
    let turn = failing_turn(&[
        ("dev-stub", SUBSTITUTE_A, None),
        ("dev-stub", SUBSTITUTE_B, None),
    ])
    .await;

    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let first = turn.assert_rerun_on(0, SUBSTITUTE_A);
    turn.fail_run(&first, "OpenCode error: upstream request failed")
        .await;

    turn.assert_rerun_on(1, SUBSTITUTE_B);
    assert_eq!(
        turn.rerun_notices().last().map(String::as_str),
        Some(
            format!(
                "This turn runs on {SUBSTITUTE_B} because {SUBSTITUTE_A} failed: \
                 OpenCode error: upstream request failed."
            )
            .as_str()
        )
    );
}

#[tokio::test]
async fn an_exhausted_chain_fails_the_turn_visibly() {
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;

    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let substitute = turn.assert_rerun_on(0, SUBSTITUTE_A);
    turn.fail_run(&substitute, "You have exceeded your usage limit.")
        .await;

    turn.assert_turn_failed();
    assert!(turn.live_run().is_none());
    assert!(turn.notices().contains(&format!(
        "No substitute is left for this turn: {SUBSTITUTE_A} failed: \
         You have exceeded your usage limit."
    )));
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(agent.model(), Some(PRIMARY_MODEL));
}

#[tokio::test]
async fn without_substitutes_the_turn_fails_as_before() {
    let turn = failing_turn(&[]).await;

    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;

    turn.assert_turn_failed();
    assert!(turn.rerun_notices().is_empty());
    assert!(turn.live_run().is_none());
    let errors = turn
        .runtime
        .owned
        .terminal_stream
        .output_records()
        .into_iter()
        .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
        .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
        .collect::<Vec<_>>();
    // The failed turn's request is dropped and marked as such (protocol 393).
    let failure = crate::provider::TurnOutcome::classify("dev-stub", SERVER_OVERLOADED);
    let not_carried_out =
        crate::agent::failed_request_notice(&crate::agent::failed_request_reason(Some(&failure)));
    let failure_notice = failure.notice();
    assert_eq!(errors, vec![failure_notice, not_carried_out]);
}

#[tokio::test]
async fn a_user_cancel_is_not_a_provider_failure() {
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;
    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    turn.runtime
        .owned
        .prompt_state_owner
        .begin_cancelling_active_prompt(&session, &turn.agent_id)
        .expect("the turn is cancelling");

    // The provider reports the interrupted turn as an error.
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;

    assert!(turn.rerun_notices().is_empty());
    assert!(turn
        .live_run()
        .is_none_or(|run| run.turn_substitute().is_none()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_substitute_waiting_for_its_provider_leaves_the_app_to_other_agents() {
    for workflow in [false, true] {
        let turn = Arc::new(
            failing_turn_with(
                &[("dev-stub", SUBSTITUTE_A, None)],
                workflow,
                "dev-stub",
                crate::config::DaemonConfig::for_tests(),
            )
            .await,
        );
        let hold = held_start(&turn);
        let failing = fail_in_background(&turn);
        assert!(
            turn.runtime
                .another_agent_starts_during(&hold, &turn.session_id)
                .await,
            "workflow: {workflow}"
        );
        failing.await.unwrap();
        turn.assert_rerun_on(0, SUBSTITUTE_A);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_stopped_while_its_substitute_starts_does_not_run_on_it() {
    for aimed_at_the_failed_run in [false, true] {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let substitutes = [("dev-stub", SUBSTITUTE_A, None)];
        let turn = Arc::new(failing_turn_with(&substitutes, false, "dev-stub", config).await);
        turn.runtime
            .owned
            .bind_agent_task_run(
                &turn.session_id,
                &turn.agent_id,
                &turn.prompt_id,
                &turn.failed_run_id,
            )
            .expect("the turn is an agent task on the failed run");
        turn.runtime.start_active_turn_with_trace_id(
            &turn.session_id,
            &turn.agent_id,
            &turn.prompt_id,
            &turn.failed_run_id,
            "trace-1",
        );
        let hold = held_start(&turn);
        let failing = fail_in_background(&turn);
        while !hold.entered() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let owned = &turn.runtime.owned;
        if aimed_at_the_failed_run {
            // Its own end finds a newer run in place and leaves the turn alone.
            let session = owned.session_store.get_session(&turn.session_id).unwrap();
            owned
                .prompt_state_owner
                .begin_cancelling_active_prompt(&session, &turn.agent_id)
                .expect("the turn is cancelling");
        } else {
            let prompt = turn.active_prompt().expect("the turn is active");
            let stop = turn
                .runtime
                .cancel_agent_prompt_with_external_authority(
                    &turn.session_id,
                    &turn.agent_id,
                    prompt.source_attachment_id(),
                    None,
                )
                .await
                .expect("the person's Stop is accepted during the start");
            if let Some(dispatch) = stop.dispatch {
                turn.runtime
                    .spawn_prompt_abort(dispatch, turn.runtime.provider_runtime_lanes.clone());
            }
        }
        hold.release();
        failing.await.unwrap();

        let over = async {
            while turn.active_prompt().is_some() || !turn.runtime.active_turn_snapshot().is_empty()
            {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(20), over)
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "the stopped turn is over and the agent idle (aimed at the failed run: {aimed_at_the_failed_run}): {:?}",
                    turn.runtime.active_turn_snapshot().keys()
                )
            });
        assert!(owned
            .terminal_stream
            .input_records()
            .iter()
            .all(|record| !String::from_utf8_lossy(&record.bytes).contains("review this change")));
        let task = owned
            .durable_state_store
            .agent_turn_task(&turn.session_id, &turn.agent_id, &turn.prompt_id)
            .unwrap()
            .expect("the turn's task");
        assert_eq!(
            task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
        );
    }
}

/// The next provider start of the turn's agent waits, as during OpenCode's install.
fn held_start(turn: &FailingTurn) -> crate::provider::ProviderInitializationHold {
    crate::provider::ProviderInitializationHold::install(
        &turn.agent_id,
        std::time::Duration::from_secs(5),
    )
}

fn fail_in_background(turn: &Arc<FailingTurn>) -> tokio::task::JoinHandle<()> {
    let turn = Arc::clone(turn);
    tokio::spawn(async move { turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await })
}

#[tokio::test]
async fn the_next_turn_starts_on_the_primary_again() {
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let substitute = turn.assert_rerun_on(0, SUBSTITUTE_A);

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &substitute, true, false, true)
        .await
        .expect("the substitute completes the turn");

    assert!(turn.active_prompt().is_none());
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&substitute)
            .unwrap()
            .state(),
        ProviderRunState::Ended,
        "the substitute served only its turn"
    );
    let next_run = turn
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
        })
        .await
        .expect("the next turn launches its provider");
    let next_run = turn
        .runtime
        .owned
        .provider_store
        .get_run(&next_run)
        .unwrap();
    assert_eq!(next_run.model(), PRIMARY_MODEL);
    assert!(next_run.turn_substitute().is_none());
}

#[tokio::test]
async fn after_a_usage_limit_the_next_turn_asks_the_primary_again() {
    crate::test_support::isolated_env_test!();
    let turn = failing_turn_with(
        &[("dev-stub", SUBSTITUTE_A, None)],
        false,
        "codex",
        crate::config::DaemonConfig::for_tests(),
    )
    .await;
    crate::test_support::authenticate_provider_account(
        &turn.runtime.owned.provider_account_profiles,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "codex",
        "default",
    )
    .unwrap();
    turn.fail_run(
        &turn.failed_run_id,
        "Provider prompt dispatch failed: Codex error [usage_limit_exceeded]: \
         You've hit your usage limit.",
    )
    .await;
    let substitute = turn
        .live_run()
        .filter(|run| run.model() == SUBSTITUTE_A && run.turn_substitute().is_some())
        .expect("the turn reruns on the substitute")
        .id()
        .to_string();
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &substitute, true, false, true)
        .await
        .expect("the substitute completes the turn");

    // The primary may reset at any time: its provider, not a mark the refusal
    // left, says whether it runs the next turn.
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert!(
        !turn
            .runtime
            .owned
            .admit_agent_account(&agent, None, "next turn")
            .expect("the next turn is admitted"),
        "the next turn starts on the primary, not on the substitute"
    );
}

#[tokio::test]
async fn a_finished_substitute_run_is_never_reused_for_another_turn() {
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let substitute = turn.assert_rerun_on(0, SUBSTITUTE_A);
    // Settle the turn without the runtime's substitute cleanup.
    turn.runtime
        .owned
        .complete_local_prompt_without_advance(&turn.session_id, &turn.agent_id, Some(&substitute))
        .unwrap();
    assert_eq!(
        turn.live_run().map(|run| run.id().to_string()),
        Some(substitute.clone())
    );

    let next_run = turn
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
        })
        .await
        .expect("the next turn launches its provider");

    assert_ne!(next_run, substitute);
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&next_run)
            .unwrap()
            .model(),
        PRIMARY_MODEL
    );
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&substitute)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
}

/// Row 913: a kernel restart in the middle of a substitute's turn. The new
/// kernel holds no provider run, so only the turn's durable record can say
/// that a substitute serves it.
#[tokio::test]
async fn a_restart_continues_a_substitute_turn_on_its_substitute() {
    let config = crate::config::DaemonConfig::for_tests();
    let turn = failing_turn_with(
        &[("dev-stub", SUBSTITUTE_A, None)],
        false,
        "dev-stub",
        config.clone(),
    )
    .await;
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let substitute_run = turn.assert_rerun_on(0, SUBSTITUTE_A);
    let substitute = crate::agent::AgentSubstituteProfile::new("dev-stub", SUBSTITUTE_A, None);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while turn.active_prompt().is_none_or(|prompt| {
            prompt.durable_delivery_phase()
                != Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        }) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the substitute takes the turn");
    let FailingTurn {
        runtime,
        session_id,
        agent_id,
        prompt_id,
        worktree: _worktree,
        ..
    } = turn;
    drop(runtime);

    let app = crate::test_support::bootstrap_after_test_owner_exit(config).await;
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    assert!(
        runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .is_none(),
        "no provider run outlives the restart"
    );
    let summary = runtime.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.failed_reconciliations, 0);
    assert_eq!(summary.unrecoverable_local_prompts_cancelled, 0);
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("the turn is still active after the restart");
    assert_eq!(prompt.id(), prompt_id);
    let run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("the turn goes on in a new provider run");
    assert_ne!(run.state(), ProviderRunState::Ended);
    assert_eq!(
        run.model(),
        SUBSTITUTE_A,
        "the turn goes on on its substitute ({substitute_run} before the restart), not on the configured profile"
    );
    let serving = run
        .turn_substitute()
        .expect("the new run is the substitute's for this turn only");
    assert!(serving.serves(&prompt));
    assert_eq!(serving.tried, [substitute]);
    assert_eq!(prompt.durable_delivery_provider_run_id(), Some(run.id()));
    let agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    assert_ne!(
        agent.model(),
        Some(SUBSTITUTE_A),
        "a substitute never becomes the agent's profile"
    );
    assert!(agent.provider_resume_state().is_empty());
}

#[tokio::test]
async fn unavailable_substitute_accounts_are_skipped_in_order() {
    let turn = failing_turn(&[
        ("opencode", "deepseek-v4-pro", Some("removed-account")),
        ("dev-stub", SUBSTITUTE_B, None),
    ])
    .await;

    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;

    turn.assert_rerun_on(1, SUBSTITUTE_B);
    assert!(turn.notices().iter().any(|notice| notice
        .starts_with("Skipping substitute 1 for agent")
        && notice.contains("no longer available")));
}

#[tokio::test]
async fn a_failed_workflow_turn_reruns_without_failing_its_workflow_run() {
    let turn = failing_turn_with(
        &[("dev-stub", SUBSTITUTE_A, None)],
        true,
        "dev-stub",
        crate::config::DaemonConfig::for_tests(),
    )
    .await;
    let workflow_run_id = turn
        .active_prompt()
        .and_then(|prompt| prompt.workflow_run_id().map(str::to_string))
        .expect("the turn belongs to a workflow run");

    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;

    let substitute = turn.assert_rerun_on(0, SUBSTITUTE_A);
    let substitute = turn
        .runtime
        .owned
        .provider_store
        .get_run(&substitute)
        .unwrap();
    assert!(
        substitute.workflow_tools_enabled(),
        "the rerun launches through the workflow path"
    );
    assert!(
        turn.runtime
            .owned
            .prompt_workspace_claims
            .contains(substitute.id()),
        "the node's worktree claim moves to the substitute run"
    );
    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let workflow_run = session
        .workflow_runs()
        .iter()
        .find(|run| run.id() == workflow_run_id)
        .expect("the workflow run is still live");
    assert!(workflow_run.failure_events().is_empty());
    assert_ne!(
        workflow_run.status(),
        crate::session::WorkflowRunStatus::Failed
    );
}

#[tokio::test]
async fn a_failed_workflow_turn_keeps_its_output_follow_up_on_the_substitute_run() {
    let turn = failing_turn_with(
        &[("dev-stub", SUBSTITUTE_A, None)],
        true,
        "dev-stub",
        crate::config::DaemonConfig::for_tests(),
    )
    .await;
    let prompt = turn.active_prompt().expect("workflow turn is active");
    let workflow_run_id = prompt
        .workflow_run_id()
        .expect("workflow run id")
        .to_string();
    let workflow_node_run_id = prompt
        .workflow_node_run_id()
        .expect("workflow node run id")
        .to_string();
    {
        let mut sessions = turn.runtime.owned.session_store.write();
        sessions
            .prepare_workflow_turn(
                &turn.session_id,
                &workflow_run_id,
                &workflow_node_run_id,
                format!("workflow-ack:{workflow_node_run_id}"),
                "review this change".to_string(),
                None,
                None,
            )
            .expect("workflow turn should prepare");
        sessions
            .start_workflow_node_run(&turn.session_id, &workflow_run_id, &workflow_node_run_id)
            .expect("workflow node run should start");
    }

    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;

    let substitute_id = turn
        .live_run()
        .expect("the substitute rerun is live")
        .id()
        .to_string();
    assert_ne!(substitute_id, turn.failed_run_id);

    turn.runtime
        .apply_owned_structured_output_batch(
            &turn.session_id,
            &substitute_id,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("substitute-without-output".to_string()),
                    bytes: b"Done without structured output.".to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "substitute-without-output".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: false,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("plain completion should be accepted while output drains");
    tokio::time::sleep(std::time::Duration::from_millis(
        crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 75,
    ))
    .await;
    turn.runtime
        .apply_owned_structured_output_batch(
            &turn.session_id,
            &substitute_id,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("quiet drain should dispatch the output follow-up");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let follow_up = loop {
        if let Some(active) = turn.active_prompt().filter(|active| {
            active
                .id()
                .starts_with(crate::app::workflow_output_follow_up::FOLLOW_UP_PREFIX)
                && active.durable_delivery_provider_run_id().is_some()
        }) {
            break active;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the output follow-up was never dispatched; active={:?}",
            turn.active_prompt().map(|p| (
                p.id().to_string(),
                p.durable_delivery_provider_run_id().map(str::to_string)
            ))
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };

    assert_eq!(
        follow_up.workflow_node_run_id(),
        Some(workflow_node_run_id.as_str())
    );
    assert_eq!(
        follow_up.durable_delivery_provider_run_id(),
        Some(substitute_id.as_str()),
        "the output follow-up must stay on the rerun substitute run"
    );
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&substitute_id)
            .unwrap()
            .state(),
        ProviderRunState::Running,
        "the rerun substitute run must not be retired for the node's own output follow-up"
    );
    let agent_runs: Vec<_> = turn
        .runtime
        .owned
        .provider_store
        .list_runs()
        .into_iter()
        .filter(|run| run.agent_instance_id() == Some(turn.agent_id.as_str()))
        .collect();
    assert_eq!(
        agent_runs.len(),
        2,
        "one provider run after the rerun (failed primary + one substitute): {:?}",
        agent_runs
            .iter()
            .map(|r| (r.id().to_string(), r.model().to_string(), r.state()))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_turn_queued_behind_a_substitute_turn_starts_on_the_primary() {
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let substitute = turn.assert_rerun_on(0, SUBSTITUTE_A);
    let queued = turn
        .runtime
        .with_app_side_effect(|app| {
            let attachment = crate::app::KernelSessionService::new(app).attach(
                crate::attachment::AttachRequest::new(
                    &turn.session_id,
                    "next-turn-client",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ),
            )?;
            app.prompt_owner_submit_prepared_prompt(
                &turn.session_id,
                crate::session::PromptQueueItem::new(
                    "next-prompt",
                    attachment.id(),
                    &turn.agent_id,
                    "next turn",
                    crate::session::PromptStatus::Queued,
                ),
                false,
            )
        })
        .await
        .unwrap();
    assert!(matches!(
        queued,
        crate::session::PromptSubmissionOutcome::Queued { .. }
    ));

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &substitute, true, false, true)
        .await
        .expect("the substitute completes its turn");

    let next = turn.active_prompt().expect("the queued turn starts");
    assert_ne!(next.id(), turn.prompt_id);
    let next_run = next
        .durable_delivery_provider_run_id()
        .expect("the next turn is dispatched");
    let next_run = turn.runtime.owned.provider_store.get_run(next_run).unwrap();
    assert_eq!(next_run.model(), PRIMARY_MODEL);
    assert!(next_run.turn_substitute().is_none());
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&substitute)
            .unwrap()
            .state(),
        ProviderRunState::Ended
    );
}

/// The substitute receives the conversation it never saw, and the primary's
/// next turn receives the substitute's answer.
async fn assert_conversation_crosses_the_substitute(turn: &FailingTurn, substitute_model: &str) {
    turn.record_history(None, "Which file holds the parser?");
    turn.record_history(Some(&turn.failed_run_id), "The parser lives in parse.rs.");
    turn.record_history(None, "review this change");

    turn.record_history(
        Some(&turn.failed_run_id),
        "Partial review: parse.rs is half migrated.",
    );
    for (kind, text) in [
        (
            crate::terminal::TerminalOutputKind::ProviderTool,
            "edited parse.rs; ran cargo check; committed abc123",
        ),
        (
            crate::terminal::TerminalOutputKind::ProviderError,
            "server_overloaded after the file edit",
        ),
    ] {
        let entry = crate::history::SessionHistoryEntry::provider_output(
            &turn.session_id,
            &turn.failed_run_id,
            Some(&turn.agent_id),
            kind,
            None,
            text,
        );
        turn.runtime
            .owned
            .append_operational_history_entry(&entry, None, None, None);
    }

    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;

    let substitute = turn.assert_rerun_on(0, substitute_model);
    let inputs = turn.provider_inputs(&substitute);
    assert!(
        inputs.contains("The parser lives in parse.rs."),
        "the substitute receives the conversation it never saw"
    );
    for text in [
        "Partial review: parse.rs is half migrated.",
        "edited parse.rs; ran cargo check; committed abc123",
        "server_overloaded after the file edit",
        "Interrupted attempt of the current request",
    ] {
        assert!(
            inputs.contains(text),
            "the substitute must see the interrupted attempt: {inputs}"
        );
    }
    assert_eq!(
        inputs.matches("review this change").count(),
        1,
        "the retried prompt is the request, not part of the handoff: {inputs}"
    );
    turn.record_history(
        Some(&substitute),
        "Proposed fix: rename parse_all to parse.",
    );
    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &substitute, true, false, true)
        .await
        .expect("the substitute completes the turn");
    let next_run = turn
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
        })
        .await
        .expect("the next turn launches its provider");
    let next_run = turn
        .runtime
        .owned
        .provider_store
        .get_run(&next_run)
        .unwrap();
    assert_eq!(next_run.model(), PRIMARY_MODEL);
    assert!(next_run.turn_substitute().is_none());

    let next_prompt = turn
        .runtime
        .owned
        .prompt_with_pending_context_handoff(
            &turn.session_id,
            &turn.agent_id,
            &next_run,
            "prompt-next",
            "implement that solution",
            false,
        )
        .unwrap();
    assert!(
        next_prompt.contains("Proposed fix: rename parse_all to parse."),
        "the primary's next turn carries the substitute's answer: {next_prompt}"
    );
}

#[tokio::test]
async fn the_substitute_and_the_next_primary_turn_see_the_conversation() {
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;
    assert_conversation_crosses_the_substitute(&turn, SUBSTITUTE_A).await;
}

#[tokio::test]
async fn a_substitute_differing_only_in_effort_still_hands_the_conversation_over() {
    let turn = failing_turn(&[]).await;
    turn.runtime
        .owned
        .agent_store
        .add_agent_substitute(
            &turn.agent_id,
            crate::agent::AgentSubstituteProfile::new(
                "dev-stub",
                PRIMARY_MODEL,
                Some("low".to_string()),
            ),
        )
        .expect("configured substitute");
    assert_conversation_crosses_the_substitute(&turn, PRIMARY_MODEL).await;
}

#[tokio::test]
async fn a_substitute_on_another_account_never_resumes_the_primary_session() {
    let turn = failing_turn(&[("dev-stub", PRIMARY_MODEL, Some("backup-account"))]).await;
    let primary_session =
        crate::provider::ProviderResumeState::from_codex_thread_id("primary-thread");
    turn.runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &turn.agent_id,
            "dev-stub",
            Some(PRIMARY_MODEL.to_string()),
            None,
            None,
            primary_session.clone(),
        )
        .unwrap();

    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;

    let substitute = turn.assert_rerun_on(0, PRIMARY_MODEL);
    let substitute = turn
        .runtime
        .owned
        .provider_store
        .get_run(&substitute)
        .unwrap();
    assert_eq!(substitute.account_profile(), "backup-account");
    assert!(
        substitute.resume_state().is_empty(),
        "the substitute starts its own provider session"
    );
    assert_eq!(
        turn.runtime
            .owned
            .agent_store
            .get_agent(&turn.agent_id)
            .unwrap()
            .provider_resume_state(),
        &primary_session,
        "the configured profile keeps its session"
    );
}

impl FailingTurn {
    /// Queues "implement that solution" behind the active turn.
    pub(super) async fn queue_follow_up(&self) {
        self.runtime
            .with_app_side_effect(|app| {
                let attachment = crate::app::KernelSessionService::new(app).attach(
                    crate::attachment::AttachRequest::new(
                        &self.session_id,
                        "follow-up-client",
                        crate::attachment::ClientCapabilityLevel::FullTerminal,
                    ),
                )?;
                app.prompt_owner_submit_prepared_prompt(
                    &self.session_id,
                    crate::session::PromptQueueItem::new(
                        "follow-up",
                        attachment.id(),
                        &self.agent_id,
                        "implement that solution",
                        crate::session::PromptStatus::Queued,
                    ),
                    false,
                )
            })
            .await
            .unwrap();
    }

    async fn wait_for_primary_follow_up(&self, substitute: &str) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while !self
            .active_prompt()
            .and_then(|prompt| {
                prompt
                    .durable_delivery_provider_run_id()
                    .map(str::to_string)
            })
            .filter(|run| run != substitute)
            .is_some_and(|run| {
                self.provider_inputs(&run)
                    .contains("implement that solution")
            })
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the follow-up is never dispatched"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// The queued follow-up runs on a fresh run of the configured profile,
    /// with the substitute's answer, and the substitute run is retired.
    fn assert_follow_up_on_the_primary(&self, substitute: &str) {
        let follow_up = self.active_prompt().expect("the follow-up starts");
        assert_eq!(follow_up.prompt(), "implement that solution");
        let primary_run = follow_up
            .durable_delivery_provider_run_id()
            .expect("the follow-up is dispatched")
            .to_string();
        assert_ne!(primary_run, substitute);
        let primary_run = self
            .runtime
            .owned
            .provider_store
            .get_run(&primary_run)
            .unwrap();
        assert_eq!(primary_run.model(), PRIMARY_MODEL);
        assert!(primary_run.turn_substitute().is_none());
        let delivered = self.provider_inputs(primary_run.id());
        assert!(
            delivered.contains("implement that solution")
                && delivered.contains("Proposed fix: rename parse_all to parse."),
            "the follow-up reaches the primary with the substitute's answer: {delivered}"
        );
        assert_eq!(
            self.runtime
                .owned
                .provider_store
                .get_run(substitute)
                .unwrap()
                .state(),
            ProviderRunState::Ended
        );
    }
}

#[tokio::test]
async fn a_queued_follow_up_reaches_the_primary_with_the_substitute_answer() {
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;
    turn.record_history(None, "review this change");
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let substitute = turn.assert_rerun_on(0, SUBSTITUTE_A);
    turn.record_history(
        Some(&substitute),
        "Proposed fix: rename parse_all to parse.",
    );
    turn.queue_follow_up().await;

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &substitute, true, false, true)
        .await
        .expect("the substitute completes the turn");

    turn.assert_follow_up_on_the_primary(&substitute);
}

/// The active turn running on a structured-I/O substitute, as a Codex or
/// OpenCode substitute submits through its runtime rather than a terminal.
/// A substitute profile cannot launch `slow-structured`, so its run is built
/// by hand like the failed attempt.
async fn structured_substitute_turn() -> (FailingTurn, String) {
    let turn = failing_turn(&[]).await;
    turn.runtime
        .retire_owned_provider_run_after_terminal_failure(&turn.session_id, &turn.failed_run_id)
        .await;
    let request = crate::provider::LaunchProviderRequest::new(
        &turn.session_id,
        "dev-stub",
        "slow-structured",
        "default",
        SUBSTITUTE_A,
    )
    .with_agent_id(&turn.agent_id)
    .with_turn_substitute(Some((
        TurnSubstitute {
            prompt_id: turn.prompt_id.clone(),
            tried: vec![crate::agent::AgentSubstituteProfile::new(
                "slow-structured",
                SUBSTITUTE_A,
                None,
            )],
        },
        crate::provider::ProviderResumeState::default(),
    )));
    let mut run = crate::provider::RuntimeProviderRun::new(
        "structured-substitute",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-substitute".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-substitute-runtime".to_string()),
        },
    );
    run.mark_running();
    assert!(turn
        .runtime
        .owned
        .provider_store
        .run_uses_structured_prompt_io(&run));
    let substitute = run.id().to_string();
    turn.runtime
        .with_app_side_effect(|app| {
            app.providers_mut().insert_run_for_test(run.clone());
            app.sessions_mut()
                .set_active_provider_run(&turn.session_id, Some(substitute.clone()))
        })
        .await
        .unwrap();
    turn.runtime
        .owned
        .mark_active_prompt_delivery(
            &turn.session_id,
            &turn.agent_id,
            &turn.prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(substitute.clone()),
            None,
        )
        .unwrap();
    turn.record_history(None, "review this change");
    turn.record_history(
        Some(&substitute),
        "Proposed fix: rename parse_all to parse.",
    );
    (turn, substitute)
}

#[tokio::test]
async fn a_follow_up_queued_behind_a_structured_substitute_reaches_the_primary() {
    let (turn, substitute) = structured_substitute_turn().await;
    turn.queue_follow_up().await;

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &substitute, true, false, true)
        .await
        .expect("the substitute completes the turn");

    turn.assert_follow_up_on_the_primary(&substitute);
}

#[tokio::test]
async fn a_follow_up_queued_behind_a_cancelled_structured_substitute_reaches_the_primary() {
    let (turn, substitute) = structured_substitute_turn().await;
    turn.queue_follow_up().await;
    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    turn.runtime
        .owned
        .prompt_state_owner
        .begin_cancelling_active_prompt(&session, &turn.agent_id)
        .expect("the user cancels the substitute's turn");

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &substitute, true, false, true)
        .await
        .expect("the cancelled turn settles");

    turn.wait_for_primary_follow_up(&substitute).await;
    turn.assert_follow_up_on_the_primary(&substitute);
}

#[tokio::test]
async fn a_follow_up_promoted_by_a_structured_abort_acknowledgement_reaches_the_primary() {
    let (turn, substitute) = structured_substitute_turn().await;
    turn.queue_follow_up().await;
    let session = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let cancelling_prompt = turn
        .runtime
        .owned
        .prompt_state_owner
        .begin_cancelling_active_prompt(&session, &turn.agent_id)
        .expect("the user cancels the substitute's turn");
    let completion = turn
        .runtime
        .owned
        .provider_store
        .run_actor_completion_signal();
    let sequence = completion.sequence();
    turn.runtime
        .owned
        .provider_store
        .enqueue_structured_prompt_abort(
            turn.session_id.clone(),
            substitute.clone(),
            cancelling_prompt.id().to_string(),
        )
        .expect("the abort is sent");
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        completion.wait_for_change_after(sequence),
    )
    .await
    .expect("the provider acknowledges the abort");

    // The acknowledgement settles the cancelled turn; no terminal event follows.
    turn.runtime.reap_structured_prompt_jobs_and_dispatch();

    turn.wait_for_primary_follow_up(&substitute).await;
    turn.assert_follow_up_on_the_primary(&substitute);
}

#[tokio::test]
async fn substitute_notices_never_carry_provider_credentials() {
    const SECRET: &str = "sk-live-0123456789abcdef";
    let failure =
        format!("Provider prompt dispatch failed: upstream failed · retry later Authorization: Bearer {SECRET}");
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;

    turn.fail_run(&turn.failed_run_id, &failure).await;
    let substitute = turn.assert_rerun_on(0, SUBSTITUTE_A);
    turn.fail_run(&substitute, &failure).await;

    let notices = turn.notices();
    assert!(notices
        .iter()
        .any(|notice| notice.starts_with("This turn runs on ")));
    assert!(notices
        .iter()
        .any(|notice| notice.starts_with("No substitute is left for this turn")));
    assert!(
        notices.iter().all(|notice| !notice.contains(SECRET)),
        "{notices:?}"
    );
    assert!(
        notices
            .iter()
            .filter(|notice| notice.starts_with("This turn runs on ")
                || notice.starts_with("No substitute is left"))
            .all(|notice| notice.contains("upstream failed · retry later")),
        "the notices stay readable: {notices:?}"
    );
}

impl FailingTurn {
    async fn edit_substitutes(&self, action: crate::local::AgentSubstituteAction) {
        self.runtime
            .update_agent_substitutes(
                &self.session_id,
                &self.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID,
                action,
            )
            .await
            .expect("the substitute list is edited during the turn");
    }
}

#[tokio::test]
async fn removing_the_running_substitute_still_leaves_the_next_one_for_its_failure() {
    let turn = failing_turn(&[
        ("dev-stub", SUBSTITUTE_A, None),
        ("dev-stub", SUBSTITUTE_B, None),
    ])
    .await;
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let first = turn.assert_rerun_on(0, SUBSTITUTE_A);

    turn.edit_substitutes(crate::local::AgentSubstituteAction::Remove { index: 0 })
        .await;
    turn.fail_run(&first, "OpenCode error: upstream request failed")
        .await;

    turn.assert_rerun_on(0, SUBSTITUTE_B);
}

#[tokio::test]
async fn reordering_substitutes_mid_turn_never_replays_a_tried_one() {
    let turn = failing_turn(&[
        ("dev-stub", SUBSTITUTE_A, None),
        ("dev-stub", SUBSTITUTE_B, None),
    ])
    .await;
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let first = turn.assert_rerun_on(0, SUBSTITUTE_A);

    turn.edit_substitutes(crate::local::AgentSubstituteAction::Move {
        from_index: 0,
        to_index: 1,
    })
    .await;
    turn.fail_run(&first, "OpenCode error: upstream request failed")
        .await;
    let second = turn.assert_rerun_on(0, SUBSTITUTE_B);
    turn.fail_run(&second, "OpenCode error: upstream request failed")
        .await;

    turn.assert_turn_failed();
    assert_eq!(
        turn.rerun_notices().len(),
        2,
        "{SUBSTITUTE_A} is not tried again"
    );
}

#[tokio::test]
async fn a_failing_substitute_whose_process_is_retiring_still_hands_off_to_the_next_one() {
    let turn = failing_turn(&[
        ("dev-stub", SUBSTITUTE_A, None),
        ("dev-stub", SUBSTITUTE_B, None),
    ])
    .await;
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let first = turn.assert_rerun_on(0, SUBSTITUTE_A);
    let hold = Arc::new(
        turn.runtime
            .with_app_side_effect(|app| app.pty_mut().hold_retirement_for_test(&first))
            .await
            .expect("the first substitute has a managed PTY"),
    );
    let releaser_hold = Arc::clone(&hold);
    let releaser = tokio::spawn(async move {
        releaser_hold.entered().await;
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        releaser_hold.release();
    });

    turn.fail_run(&first, "OpenCode error: upstream request failed")
        .await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), releaser).await;
    hold.release();

    assert!(
        hold.was_entered(),
        "the first substitute retirement hold must be exercised"
    );
    let second = turn.assert_rerun_on(1, SUBSTITUTE_B);
    assert_ne!(second, first);
    let first_gone = turn
        .runtime
        .with_app_side_effect(|app| !app.pty().has_process(&first))
        .await;
    assert!(
        first_gone,
        "the first substitute process must finish retiring"
    );
}

#[tokio::test]
async fn a_finished_substitute_whose_process_is_retiring_is_replaced_on_a_fresh_target() {
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let substitute = turn.assert_rerun_on(0, SUBSTITUTE_A);
    turn.runtime
        .owned
        .complete_local_prompt_without_advance(&turn.session_id, &turn.agent_id, Some(&substitute))
        .unwrap();
    let hold = turn
        .runtime
        .with_app_side_effect(|app| app.pty_mut().hold_retirement_for_test(&substitute))
        .await
        .expect("the substitute has a managed PTY");

    let next_run = turn
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
        })
        .await
        .expect("the next primary run must launch without colliding on the retiring target");

    assert!(
        hold.was_entered(),
        "the substitute process must still be retiring during replacement"
    );
    assert_ne!(next_run, substitute);
    let next_record = turn
        .runtime
        .owned
        .provider_store
        .get_run(&next_run)
        .unwrap();
    assert_eq!(next_record.model(), PRIMARY_MODEL);
    assert!(next_record.turn_substitute().is_none());
    hold.release();
    turn.runtime
        .with_app_side_effect(|app| {
            crate::test_support::finish_provider_retirements(app);
            assert!(!app.pty().has_process(&substitute));
            assert!(app.pty().has_process(&next_run));
        })
        .await;
}

// Row 723 C2: the primary's turn fails, a substitute reruns and ends it: the
// node run names the substitute's run, never the agent's stored profile.
#[tokio::test]
async fn a_workflow_turn_a_substitute_ends_names_the_substitute_run() {
    let turn = failing_turn_with(
        &[("dev-stub", SUBSTITUTE_A, None)],
        true,
        "dev-stub",
        crate::config::DaemonConfig::for_tests(),
    )
    .await;
    let workflow_run_id = turn
        .active_prompt()
        .and_then(|prompt| prompt.workflow_run_id().map(str::to_string))
        .expect("the turn belongs to a workflow run");
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let substitute = turn.assert_rerun_on(0, SUBSTITUTE_A);
    let substitute_run = turn
        .runtime
        .owned
        .provider_store
        .get_run(&substitute)
        .unwrap();

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &substitute, true, false, true)
        .await
        .expect("the substitute completes the turn");

    let host_daemon_id = turn
        .runtime
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap()
        .host_daemon_id()
        .to_string();
    let durable = turn
        .runtime
        .owned
        .durable_state_store
        .resolve_workflow_run(&host_daemon_id, &turn.session_id, &workflow_run_id)
        .expect("the durable run should load")
        .expect("the durable run should exist");
    assert_eq!(
        durable.node_runs()[0].ran_on(),
        Some(&crate::session::WorkflowNodeRunProvider {
            provider_run_id: substitute,
            provider: "dev-stub".to_string(),
            model: SUBSTITUTE_A.to_string(),
            account_profile: substitute_run.account_profile().to_string(),
        })
    );
    let agent = turn
        .runtime
        .owned
        .agent_store
        .get_agent(&turn.agent_id)
        .unwrap();
    assert_eq!(
        agent.model(),
        Some(PRIMARY_MODEL),
        "the stored profile never changes"
    );
}

#[tokio::test]
async fn substitute_handoff_waits_for_a_retiring_provider_process() {
    let turn = failing_turn(&[]).await;
    for effort in ["low", "high"] {
        turn.runtime
            .owned
            .agent_store
            .add_agent_substitute(
                &turn.agent_id,
                crate::agent::AgentSubstituteProfile::new(
                    "dev-stub",
                    "distributed-scale-shared-pty",
                    Some(effort.to_string()),
                ),
            )
            .expect("configured substitute");
    }

    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let first = turn.assert_rerun_on(0, "distributed-scale-shared-pty");
    let first_for_hold = first.clone();
    let hold = turn
        .runtime
        .with_app_side_effect(move |app| app.pty_mut().hold_retirement_for_test(&first_for_hold))
        .await
        .expect("retirement hold should attach to live substitute");
    let releaser = tokio::spawn(async move {
        hold.entered().await;
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        hold.release();
    });

    turn.fail_run(&first, "OpenCode error: upstream request failed")
        .await;
    releaser.await.unwrap();

    let second = turn.assert_rerun_on(1, "distributed-scale-shared-pty");
    assert_ne!(second, first);
    let first_for_check = first.clone();
    let still_present = turn
        .runtime
        .with_app_side_effect(move |app| {
            Ok::<_, crate::error::DaemonError>(app.pty().has_process(&first_for_check))
        })
        .await
        .unwrap();
    assert!(
        !still_present,
        "the retired substitute process must be gone once handoff completes"
    );
}

#[tokio::test]
async fn finished_substitute_run_relaunch_succeeds_while_old_process_is_retiring() {
    let turn = failing_turn(&[("dev-stub", SUBSTITUTE_A, None)]).await;
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let substitute = turn.assert_rerun_on(0, SUBSTITUTE_A);
    turn.runtime
        .owned
        .complete_local_prompt_without_advance(&turn.session_id, &turn.agent_id, Some(&substitute))
        .unwrap();
    let sub_for_hold = substitute.clone();
    let hold = turn
        .runtime
        .with_app_side_effect(move |app| app.pty_mut().hold_retirement_for_test(&sub_for_hold))
        .await
        .expect("retirement hold should attach to finished substitute");

    let next_run = turn
        .runtime
        .with_app_side_effect(|app| {
            app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
        })
        .await
        .expect("relaunch onto fresh target must succeed while old process retires");

    assert_ne!(next_run, substitute);
    assert_eq!(
        turn.runtime
            .owned
            .provider_store
            .get_run(&next_run)
            .unwrap()
            .model(),
        PRIMARY_MODEL
    );
    hold.release();
    turn.runtime
        .with_app_side_effect(|app| {
            crate::test_support::finish_provider_retirements(app);
            Ok::<_, crate::error::DaemonError>(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn queued_follow_up_after_substitute_waits_for_retiring_substitute_process() {
    let turn = failing_turn(&[("dev-stub", "distributed-scale-shared-pty", None)]).await;
    turn.record_history(None, "review this change");
    turn.fail_run(&turn.failed_run_id, SERVER_OVERLOADED).await;
    let substitute = turn.assert_rerun_on(0, "distributed-scale-shared-pty");
    // Put the primary on the same shared PTY target so the queued follow-up
    // must wait for the substitute's retirement to finish.
    turn.runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &turn.agent_id,
            "dev-stub",
            Some("distributed-scale-shared-pty".to_string()),
            None,
            None,
            crate::provider::ProviderResumeState::default(),
        )
        .unwrap();
    turn.record_history(
        Some(&substitute),
        "Proposed fix: rename parse_all to parse.",
    );
    turn.queue_follow_up().await;
    let sub_for_hold = substitute.clone();
    let hold = turn
        .runtime
        .with_app_side_effect(move |app| app.pty_mut().hold_retirement_for_test(&sub_for_hold))
        .await
        .expect("retirement hold should attach to substitute");
    let releaser = tokio::spawn(async move {
        hold.entered().await;
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        hold.release();
    });

    turn.runtime
        .settle_owned_provider_prompt(&turn.session_id, &substitute, true, false, true)
        .await
        .expect("the substitute completes the turn");
    releaser.await.unwrap();

    let follow_up = turn.active_prompt().expect("the queued follow-up starts");
    assert_eq!(follow_up.prompt(), "implement that solution");
    let primary_run = follow_up
        .durable_delivery_provider_run_id()
        .expect("the follow-up is dispatched")
        .to_string();
    assert_ne!(primary_run, substitute);
    let primary_run = turn
        .runtime
        .owned
        .provider_store
        .get_run(&primary_run)
        .unwrap();
    assert!(primary_run.turn_substitute().is_none());
}
