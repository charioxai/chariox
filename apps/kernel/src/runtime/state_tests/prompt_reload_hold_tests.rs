// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 741: a turn that ends while a planned reload holds admission closed must not cancel the
//! prompt queued behind it. It waits for the next kernel, or for this one when the reload opens
//! admission again.
use chariox_kernel_state::runtime::state::DaemonAppStateExt as _;
use std::sync::Arc;
use tokio::sync::Mutex;

/// Runs a reload-admission test on a fresh current-thread Tokio runtime after
/// `isolated_env_test!()` moves the test into its own process so process-wide
/// `ADMISSION_CLOSED` / `HELD_FOR_RELOAD` / `START_HELD` cannot race with
/// parallel tests.
fn run_async(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime should build")
        .block_on(future);
}

#[test]
fn a_turn_ending_while_a_reload_holds_admission_keeps_the_queued_prompt() {
    crate::test_support::isolated_env_test!();
    run_async(async {
        let worktree = crate::test_support::TestWorktree::new("prompt-reload-hold");
        let mut app = crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "reload-hold-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("test client should attach");
        let provider_run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("provider run should launch");
        app.update_provider_run_projection(provider_run.clone());
        let crate::session::PromptSubmissionOutcome::Started { prompt: active } = app
            .submit_prompt(
                session.id(),
                attachment.id(),
                Some(agent.id()),
                "the turn that ends during the reload",
                Vec::new(),
            )
            .expect("active prompt should start")
        else {
            panic!("first prompt should start immediately");
        };
        let crate::session::PromptSubmissionOutcome::Queued { prompt: queued } = app
            .submit_prompt(
                session.id(),
                attachment.id(),
                Some(agent.id()),
                "the person's queued message",
                Vec::new(),
            )
            .expect("second prompt should queue")
        else {
            panic!("second prompt should queue behind the active one");
        };
        let app = Arc::new(Mutex::new(app));
        let router =
            crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
        let runtime = router.runtime_state();
        runtime.owned.note_prompt_started(provider_run.id());
        let session_state = runtime
            .owned
            .session_store
            .get_session(session.id())
            .expect("session state should exist");
        let next_queued = runtime
            .owned
            .prompt_state_owner
            .peek_next_queued_prompt(&session_state, agent.id())
            .expect("the queued prompt is next");
        assert_eq!(next_queued.id(), queued.id());

        let reload = crate::hot_reload::ReloadAdmissionClosedForTests::new();
        let completion = runtime
            .owned
            .complete_local_prompt_with_queued_advance_if_matches(
                session.id(),
                agent.id(),
                Some(provider_run.id()),
                &next_queued,
                Some(active.id()),
            )
            .expect("completion should succeed")
            .expect("completion should match the active prompt");
        assert_eq!(
            completion.completion.completed.status(),
            crate::session::PromptStatus::Completed
        );
        assert!(
            completion.completion.started_next.is_none() && completion.dispatch.is_none(),
            "nothing starts while the reload holds admission closed"
        );
        let snapshot = runtime
            .owned
            .session_snapshot(session.id())
            .expect("session snapshot should load");
        let still_queued = snapshot
            .queued_prompts_for_agent(agent.id())
            .expect("the queued prompt is still projected");
        assert_eq!(still_queued.len(), 1);
        assert_eq!(still_queued[0].id(), queued.id());
        assert_eq!(
            still_queued[0].status(),
            crate::session::PromptStatus::Queued,
            "the person's queued message is kept, not cancelled"
        );
        let held = crate::hot_reload::HeldForReload {
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
            work: crate::hot_reload::HeldForReloadWork::QueuedPrompt,
        };
        assert!(crate::hot_reload::held_for_reload_for_tests().contains(&held));
        // The reload opens admission again (refused or spoiled): the held queue is taken to start.
        drop(reload);
        assert!(!crate::hot_reload::held_for_reload_for_tests().contains(&held));
    });
}

/// A queued prompt promoted on the deferred path, its submit not started yet.
struct PromotedPrompt {
    _worktree: crate::test_support::TestWorktree,
    config: crate::config::DaemonConfig,
    runtime: super::KernelRuntimeState,
    session_id: String,
    agent_id: String,
    provider_run_id: String,
    queued: crate::session::PromptQueueItem,
    dispatch: crate::app::KernelPromptDispatch,
}

impl PromotedPrompt {
    fn active_prompt(&self) -> Option<crate::session::PromptQueueItem> {
        active_prompt(&self.runtime, &self.session_id, &self.agent_id)
    }
}

fn active_prompt(
    runtime: &super::KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
) -> Option<crate::session::PromptQueueItem> {
    runtime.owned.prompt_state_owner.active_prompt_for_agent(
        &runtime
            .owned
            .session_store
            .get_session(session_id)
            .expect("session state should exist"),
        agent_id,
    )
}

/// The deferred path: a queued prompt carrying inbox wakes is promoted on a structured run and
/// submitted after the completion returns, without the admission it was promoted under.
async fn a_promoted_prompt_with_its_submit_due(name: &str) -> PromotedPrompt {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    use crate::session::{PromptQueueItem, PromptStatus, PromptSubmissionOutcome};
    let worktree = crate::test_support::TestWorktree::new(name);
    let config = crate::config::DaemonConfig::for_tests();
    let mut app =
        crate::app::DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_worktree(worktree.path().to_string_lossy().as_ref()),
        )
        .expect("agent should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "reload-refused-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("test client should attach");
    let provider_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "slow-structured",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(provider_run.clone());
    let PromptSubmissionOutcome::Started { prompt: active } = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "the turn that ends during the reload",
            Vec::new(),
        )
        .expect("active prompt should start")
    else {
        panic!("first prompt should start immediately");
    };
    let Outcome::Event(wake) = app
        .durable_state_store()
        .agent_lifecycle(Operation::Occur(occurrence(
            session.id(),
            agent.id(),
            "reload-test",
            "wake-during-reload",
            "timer",
            serde_json::json!({ "label": "wake during the reload" }),
        )))
        .expect("the wake is recorded")
    else {
        panic!("the wake is an inbox event");
    };
    let woken = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "the message queued with a wake",
        PromptStatus::Queued,
    )
    .with_inbox_wakes(vec![wake.sequence]);
    let PromptSubmissionOutcome::Queued { prompt: queued } = app
        .prompt_owner_submit_prepared_prompt(session.id(), woken, false)
        .expect("second prompt should queue")
    else {
        panic!("second prompt should queue behind the active one");
    };
    let app = Arc::new(Mutex::new(app));
    let runtime = super::super::provider_launch_owned_state::owned_runtime_state(&app).await;
    runtime.start_work_held_for_reload_on_reopen();
    runtime.owned.note_prompt_started(provider_run.id());
    let session_state = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session state should exist");
    let next_queued = runtime
        .owned
        .prompt_state_owner
        .peek_next_queued_prompt(&session_state, agent.id())
        .expect("the queued prompt is next");
    let completion = runtime
        .owned
        .complete_local_prompt_with_queued_advance_if_matches(
            session.id(),
            agent.id(),
            Some(provider_run.id()),
            &next_queued,
            Some(active.id()),
        )
        .expect("completion should succeed")
        .expect("completion should match the active prompt");
    let Some(super::super::owned::NextPromptDispatch::Submit(dispatch)) = completion.dispatch
    else {
        panic!("a prompt with inbox wakes is submitted after the completion returns");
    };
    assert_eq!(dispatch.prompt_id, queued.id());
    PromotedPrompt {
        _worktree: worktree,
        config,
        runtime,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
        provider_run_id: provider_run.id().to_string(),
        queued,
        dispatch,
    }
}

/// A reload closes admission between the promotion and the submit: it refuses the submit, and
/// the settlement fails the dispatch as it does after any deferred submit.
async fn refused_by_a_reload(
    promoted: &PromotedPrompt,
) -> crate::hot_reload::ReloadAdmissionClosedForTests {
    let reload = crate::hot_reload::ReloadAdmissionClosedForTests::new();
    let runtime = &promoted.runtime;
    let refused = runtime
        .enqueue_prompt_dispatch_after_liveness(&promoted.dispatch, &runtime.owned)
        .await
        .expect_err("the closed admission refuses the submit");
    assert!(crate::hot_reload::refused_for_reload(&refused), "{refused}");
    runtime
        .fail_prompt_dispatch(promoted.dispatch.clone(), refused)
        .await
        .expect("the refused prompt is held");
    reload
}

/// The prompt stays the agent's active turn and is submitted when the reload opens admission
/// again.
#[test]
fn a_promoted_prompt_whose_submit_a_reload_refused_is_submitted_after_admission_reopens() {
    crate::test_support::isolated_env_test!();
    run_async(async {
        let promoted = a_promoted_prompt_with_its_submit_due("prompt-reload-refused-submit").await;
        let reload = refused_by_a_reload(&promoted).await;
        let queued_id = promoted.queued.id().to_string();
        let held_prompt = promoted
            .active_prompt()
            .expect("the promoted prompt is not cancelled");
        assert_eq!(held_prompt.id(), queued_id);
        assert_eq!(
            held_prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Accepted),
            "the provider never received it: a successor's restart recovery submits it"
        );
        let held = crate::hot_reload::HeldForReload {
            session_id: promoted.session_id.clone(),
            agent_id: promoted.agent_id.clone(),
            work: crate::hot_reload::HeldForReloadWork::PromotedPrompt {
                prompt_id: queued_id.clone(),
            },
        };
        assert!(crate::hot_reload::held_for_reload_for_tests().contains(&held));

        // The reload opens admission again: the held prompt reaches the provider.
        drop(reload);
        let runtime = &promoted.runtime;
        let submitted = submitted_job(runtime, &queued_id)
            .await
            .expect("the held prompt is submitted after admission reopens");
        assert_eq!(submitted.provider_run_id, promoted.provider_run_id);
        assert!(submitted.result.is_ok());
        assert_eq!(
            active_prompt(runtime, &promoted.session_id, &promoted.agent_id)
                .map(|prompt| prompt.id().to_string()),
            Some(queued_id)
        );
    });
}

/// The provider's finished submit of this prompt, within ten seconds.
async fn submitted_job(
    runtime: &super::KernelRuntimeState,
    prompt_id: &str,
) -> Result<crate::provider::FinishedProviderPromptSubmitJob, tokio::time::error::Elapsed> {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(job) = runtime
                .owned
                .provider_store
                .drain_finished_structured_prompt_submit_jobs()
                .into_iter()
                .find(|job| job.prompt_id == prompt_id)
            {
                break job;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
}

/// Unwraps the `<user_request>...</user_request>` body when the provider transport encoded a
/// context handoff wrapper around the prompt text.
fn submitted_user_request_text(prompt: &str) -> &str {
    const START: &str = "<user_request>\n";
    const END: &str = "\n</user_request>";
    if let Some(rest) = prompt.split_once(START).map(|(_, rest)| rest) {
        if let Some((body, _)) = rest.split_once(END) {
            return body;
        }
    }
    prompt
}

/// The reload committed: this kernel ends, the provider holds no turn to hand over, and the
/// next kernel's restart recovery must submit the person's message itself, not a continuation
/// of a submit that never happened.
async fn assert_the_next_kernel_submits_the_message(promoted: PromotedPrompt) {
    let PromotedPrompt {
        _worktree,
        config,
        runtime,
        session_id,
        agent_id,
        queued,
        ..
    } = promoted;
    drop(runtime);
    // The old kernel's tasks end before it lets go of the durable state.
    let mut starts = 0;
    let app = loop {
        match crate::app::DaemonApp::bootstrap(config.clone()) {
            Ok(app) => break app,
            Err(error) if starts < 200 => {
                starts += 1;
                tracing::debug!(%error, "the old kernel still holds the durable state");
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(error) => panic!("the next kernel starts: {error:?}"),
        }
    };
    let successor =
        super::super::provider_launch_owned_state::owned_runtime_state(&Arc::new(Mutex::new(app)))
            .await;

    let summary = successor.recover_durable_runtime_after_restart().await;

    assert_eq!(summary.accepted_local_redispatched, 1, "{summary:?}");
    assert_eq!(summary.uncertain_original_redispatched, 0, "{summary:?}");
    assert_eq!(summary.provider_continuations_dispatched, 0, "{summary:?}");
    assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
    let submitted = submitted_job(&successor, queued.id())
        .await
        .expect("the next kernel submits the person's message");
    assert!(submitted.result.is_ok(), "{:?}", submitted.result);
    let submitted_text = successor
        .owned
        .provider_store
        .recorded_structured_submit_prompts()
        .into_iter()
        .find(|(run_id, prompt_id, _)| {
            run_id == &submitted.provider_run_id && prompt_id == queued.id()
        })
        .map(|(_, _, text)| text)
        .expect("the submitted prompt text is recorded");
    assert_eq!(
        submitted_user_request_text(&submitted_text),
        "the message queued with a wake",
        "a never-submitted promoted prompt must use raw redispatch, not a continuation: {submitted_text:?}"
    );
    assert!(
        !submitted_text.contains("[Chariox recovery operation "),
        "a never-submitted promoted prompt must not emit a recovery continuation: {submitted_text:?}"
    );
    let turn = active_prompt(&successor, &session_id, &agent_id)
        .expect("the person's message is the agent's turn");
    assert_eq!(turn.id(), queued.id());
    assert_eq!(turn.prompt(), "the message queued with a wake");
}

#[test]
fn a_promoted_prompt_whose_submit_a_committed_reload_refused_reaches_the_next_kernel() {
    crate::test_support::isolated_env_test!();
    run_async(async {
        let promoted =
            a_promoted_prompt_with_its_submit_due("prompt-reload-committed-submit").await;
        refused_by_a_reload(&promoted).await.commit();
        assert_the_next_kernel_submits_the_message(promoted).await;
    });
}

/// The reload commits while the submit is still preparing, before it reaches the provider's
/// mailbox: the shutdown aborts the suspended dispatch, and nothing refused it.
#[test]
fn a_reload_committing_while_a_promoted_prompt_prepares_its_submit_leaves_it_to_the_next_kernel() {
    crate::test_support::isolated_env_test!();
    run_async(async {
        let promoted =
            a_promoted_prompt_with_its_submit_due("prompt-reload-preparing-submit").await;
        // The submit's preparation waits on the Room's secret barrier, its last await before the
        // mailbox. Every waiter holds the barrier, so its count shows the dispatch suspended there.
        let barrier = promoted
            .runtime
            .owned
            .room_secret_observations
            .barrier(&promoted.session_id)
            .expect("the Room barrier exists");
        let held_barrier = barrier.clone().write_owned().await;
        let holders = Arc::strong_count(&barrier);
        let dispatching = {
            let runtime = promoted.runtime.clone();
            let dispatch = promoted.dispatch.clone();
            tokio::spawn(async move {
                runtime
                    .enqueue_prompt_dispatch_after_liveness(&dispatch, &runtime.owned)
                    .await
            })
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while Arc::strong_count(&barrier) == holders {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the submit suspends in its preparation");

        // The reload finds no busy run and commits; the shutdown aborts the suspended dispatch.
        crate::hot_reload::ReloadAdmissionClosedForTests::new().commit();
        dispatching.abort();
        assert!(dispatching.await.is_err_and(|error| error.is_cancelled()));
        drop(held_barrier);
        assert_eq!(
            promoted
                .active_prompt()
                .and_then(|prompt| prompt.durable_delivery_phase()),
            Some(crate::session::DurablePromptDeliveryPhase::Accepted),
            "the provider never received it"
        );
        assert_the_next_kernel_submits_the_message(promoted).await;
    });
}

/// A promotion and its submit hold reload admission, and an output poll takes it inside the
/// provider service lock. Neither may take the provider service lock while holding admission:
/// with a reload's close waiting between them each would wait for the other and the kernel
/// would stall. The test-mode lock order fails such an acquisition at once, whatever the timing.
#[tokio::test]
async fn a_queued_prompt_reaches_the_provider_without_taking_its_lock_inside_reload_admission() {
    let promoted = a_promoted_prompt_with_its_submit_due("prompt-reload-lock-order").await;
    let runtime = &promoted.runtime;
    runtime
        .enqueue_prompt_dispatch_after_liveness(&promoted.dispatch, &runtime.owned)
        .await
        .expect("the promoted prompt is submitted");
    let submitted = submitted_job(runtime, promoted.queued.id())
        .await
        .expect("the provider receives the person's message");
    assert!(submitted.result.is_ok(), "{:?}", submitted.result);
    // A poll's order: the provider service lock, then admission.
    let service = runtime.owned.provider_store.read();
    drop(crate::hot_reload::admit_provider_work().expect("admission is open"));
    drop(service);
}

#[test]
fn reload_admission_ranks_after_the_provider_service_lock() {
    let service = crate::runtime::checked_lock::CheckedMutex::new("provider_service", ());
    let admission = crate::hot_reload::admit_provider_work().expect("admission is open");
    let inversion = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _service = service.lock().unwrap();
    }));
    assert!(
        inversion.is_err(),
        "the provider service lock inside admission"
    );
    drop(admission);
    let _service = service.lock().unwrap();
    drop(crate::hot_reload::admit_provider_work().expect("admission is open"));
}

/// A running turn on `slow-structured` whose model was just changed mid-turn, ready for its
/// step-boundary swap.
struct RunningSettingsSwapTurn {
    _worktree: crate::test_support::TestWorktree,
    config: crate::config::DaemonConfig,
    runtime: super::KernelRuntimeState,
    session_id: String,
    agent_id: String,
    old_run_id: String,
    prompt_id: String,
}

impl RunningSettingsSwapTurn {
    async fn start(name: &str, next_model: &str) -> Self {
        Self::start_with_config(name, next_model, crate::config::DaemonConfig::for_tests()).await
    }

    async fn start_with_config(
        name: &str,
        next_model: &str,
        config: crate::config::DaemonConfig,
    ) -> Self {
        let worktree = crate::test_support::TestWorktree::new(name);
        let mut app = crate::app::DaemonApp::bootstrap(config.clone())
            .expect("daemon bootstrap should succeed");
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "slow-structured")
                    .with_model("primary-model")
                    .with_worktree(worktree.path().to_string_lossy().as_ref()),
            )
            .expect("agent should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "swap-reload-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("test client should attach");
        let provider_run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "slow-structured",
                    "default",
                    "primary-model",
                )
                .with_agent_id(agent.id())
                .with_working_directory(worktree.path().to_path_buf()),
            )
            .expect("provider run should launch");
        app.update_provider_run_projection(provider_run.clone());
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .submit_prompt(
                session.id(),
                attachment.id(),
                Some(agent.id()),
                "continue this turn across a reload",
                Vec::new(),
            )
            .expect("active prompt should start")
        else {
            panic!("prompt should start immediately");
        };
        let app = Arc::new(Mutex::new(app));
        let runtime = super::super::provider_launch_owned_state::owned_runtime_state(&app).await;
        runtime.start_work_held_for_reload_on_reopen();
        let initial_submit = submitted_job(&runtime, prompt.id())
            .await
            .expect("initial prompt submit on old run should finish");
        assert_eq!(initial_submit.provider_run_id, provider_run.id());
        assert!(initial_submit.result.is_ok(), "{:?}", initial_submit.result);
        runtime
            .owned
            .mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(provider_run.id().to_string()),
                None,
            )
            .expect("active prompt delivery should be marked");
        runtime
            .update_agent_profile(
                session.id(),
                agent.id(),
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                None,
                Some(next_model.to_string()),
                None,
            )
            .await
            .expect("running agent accepts a mid-turn model change");
        assert!(
            runtime
                .owned
                .provider_store
                .get_run(provider_run.id())
                .expect("old run exists")
                .settings_stale(),
            "old run is marked stale after mid-turn model change"
        );
        Self {
            _worktree: worktree,
            config,
            runtime,
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
            old_run_id: provider_run.id().to_string(),
            prompt_id: prompt.id().to_string(),
        }
    }

    fn notices(&self) -> Vec<String> {
        self.runtime
            .owned
            .terminal_stream
            .notice_records()
            .into_iter()
            .map(|notice| notice.message)
            .collect()
    }

    fn history_texts(&self) -> Vec<String> {
        self.runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&self.session_id, Some(&self.agent_id))
            .expect("session history loads")
            .into_iter()
            .map(|entry| entry.text)
            .collect()
    }

    fn live_run(&self) -> Option<crate::provider::RuntimeProviderRun> {
        self.runtime
            .owned
            .provider_store
            .get_run_for_agent(&self.session_id, &self.agent_id)
    }
}

/// Row 826: a mid-turn settings swap whose continuation a hot reload refuses must stay active and
/// continue on the new settings once admission reopens, instead of failing the turn visibly.
#[test]
fn a_mid_turn_settings_swap_refused_by_a_reload_continues_after_admission_reopens() {
    crate::test_support::isolated_env_test!();
    run_async(async {
        let turn = RunningSettingsSwapTurn::start("swap-reload-reopen", "next-model").await;
        let reload = crate::hot_reload::ReloadAdmissionClosedForTests::new();

        let swapped = turn
            .runtime
            .swap_turn_process_at_step_boundary(&turn.session_id, &turn.old_run_id)
            .await
            .expect("a reload refusal holds the settings swap instead of failing the turn");
        assert!(swapped);
        let held_prompt = active_prompt(&turn.runtime, &turn.session_id, &turn.agent_id)
            .expect("the turn stays active while held for the reload");
        assert_eq!(held_prompt.id(), turn.prompt_id);
        assert_eq!(
            held_prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Accepted),
            "the continuation never reached the new provider yet"
        );
        assert!(
            turn.history_texts()
                .iter()
                .all(|entry| !entry.contains("The turn could not go on with the new settings")),
            "no visible turn failure entry while held: {:?}",
            turn.history_texts()
        );
        assert!(
            turn.notices()
                .iter()
                .all(|notice| !notice.contains("changed to next-model")),
            "settings notice waits until the continuation goes out: {:?}",
            turn.notices()
        );
        assert!(
            crate::hot_reload::held_for_reload_for_tests()
                .iter()
                .any(|held| {
                    held.session_id == turn.session_id
                        && held.agent_id == turn.agent_id
                        && matches!(
                            &held.work,
                            crate::hot_reload::HeldForReloadWork::SettingsSwap(swap)
                                if swap.prompt_id == turn.prompt_id
                        )
                }),
            "settings swap continuation is registered in held-for-reload state"
        );

        // Admission reopens (the reload was spoiled or refused): the held continuation goes out.
        drop(reload);
        let submitted = submitted_job(&turn.runtime, &turn.prompt_id)
            .await
            .expect("the held settings swap continuation is submitted after admission reopens");
        assert!(submitted.result.is_ok(), "{:?}", submitted.result);
        assert_ne!(submitted.provider_run_id, turn.old_run_id);
        let new_run = turn.live_run().expect("the replacement run is live");
        assert_eq!(new_run.id(), submitted.provider_run_id);
        assert_eq!(new_run.model(), "next-model");
        let resumed = active_prompt(&turn.runtime, &turn.session_id, &turn.agent_id)
            .expect("the same turn stays active");
        assert_eq!(resumed.id(), turn.prompt_id);
        assert!(
            resumed.durable_recovery_operation_id().is_some(),
            "the resumed swap runs as one durable continuation operation"
        );
        assert!(
            turn.history_texts()
                .iter()
                .all(|entry| !entry.contains("The turn could not go on with the new settings")),
            "{:?}",
            turn.history_texts()
        );
        let settings_notices: Vec<String> = turn
            .notices()
            .into_iter()
            .filter(|notice| notice.contains("changed to"))
            .collect();
        assert_eq!(
            settings_notices,
            vec!["Model changed to next-model by you, continuing.".to_string()]
        );
    });
}

/// Row 826: when the reload that refused the settings-swap continuation commits, the next kernel's
/// restart recovery resumes the active turn on the agent's persisted new settings.
#[test]
fn a_mid_turn_settings_swap_refused_by_a_committed_reload_resumes_on_the_next_kernel() {
    crate::test_support::isolated_env_test!();
    run_async(async {
        let turn = RunningSettingsSwapTurn::start("swap-reload-commit", "next-model").await;
        let reload = crate::hot_reload::ReloadAdmissionClosedForTests::new();

        let swapped = turn
            .runtime
            .swap_turn_process_at_step_boundary(&turn.session_id, &turn.old_run_id)
            .await
            .expect("a reload refusal holds the settings swap instead of failing the turn");
        assert!(swapped);
        reload.commit();

        let RunningSettingsSwapTurn {
            _worktree,
            config,
            runtime,
            session_id,
            agent_id,
            prompt_id,
            ..
        } = turn;
        drop(runtime);
        let mut starts = 0;
        let app = loop {
            match crate::app::DaemonApp::bootstrap(config.clone()) {
                Ok(app) => break app,
                Err(_error) if starts < 200 => {
                    starts += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Err(error) => panic!("the next kernel starts: {error:?}"),
            }
        };
        let successor = super::super::provider_launch_owned_state::owned_runtime_state(&Arc::new(
            Mutex::new(app),
        ))
        .await;

        let summary = successor.recover_durable_runtime_after_restart().await;
        assert_eq!(summary.provider_continuations_dispatched, 1, "{summary:?}");
        assert_eq!(summary.accepted_local_redispatched, 0, "{summary:?}");
        assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
        let submitted = submitted_job(&successor, &prompt_id)
            .await
            .expect("the next kernel submits the active turn");
        assert!(submitted.result.is_ok(), "{:?}", submitted.result);
        let submitted_text = successor
            .owned
            .provider_store
            .recorded_structured_submit_prompts()
            .into_iter()
            .find(|(run_id, submitted_prompt_id, _)| {
                run_id == &submitted.provider_run_id && submitted_prompt_id == &prompt_id
            })
            .map(|(_, _, text)| text)
            .expect("the continuation prompt text is recorded");
        let submitted_body = submitted_user_request_text(&submitted_text);
        assert!(
            submitted_body.starts_with("[Chariox recovery operation "),
            "successor reload recovery must dispatch a continuation, got: {submitted_body:?}"
        );
        assert!(
        submitted_body.contains("Continue the active task from the current"),
        "continuation prompt must instruct continuing from current state, got: {submitted_body:?}"
    );
        assert!(
        submitted_body.contains("Do not repeat completed tool calls or external side effects."),
        "continuation prompt must guard against duplicating side effects, got: {submitted_body:?}"
    );
        assert_ne!(
            submitted_body, "continue this turn across a reload",
            "must not replay the raw original user prompt verbatim"
        );
        let live_run = successor
            .owned
            .provider_store
            .get_run(&submitted.provider_run_id)
            .expect("replacement run exists on successor");
        assert_eq!(live_run.model(), "next-model");
        let recovered = active_prompt(&successor, &session_id, &agent_id)
            .expect("the turn is still active on the successor kernel");
        assert_eq!(recovered.id(), prompt_id);
        assert!(recovered.durable_recovery_operation_id().is_some());
    });
}

/// Row 826: a second settings change while the swap is held for a reload folds into the resumed
/// continuation so the turn continues on the latest settings with one notice.
#[test]
fn a_second_settings_change_while_a_swap_is_held_for_reload_applies_on_reopen() {
    crate::test_support::isolated_env_test!();
    run_async(async {
        let turn =
            RunningSettingsSwapTurn::start("swap-reload-second-change", "interim-model").await;
        let reload = crate::hot_reload::ReloadAdmissionClosedForTests::new();

        assert!(turn
            .runtime
            .swap_turn_process_at_step_boundary(&turn.session_id, &turn.old_run_id)
            .await
            .expect("the first swap is held for the reload"));
        let interim_run_id = turn
            .live_run()
            .expect("the interim run was started before admission refused the submit")
            .id()
            .to_string();

        turn.runtime
            .update_agent_profile(
                &turn.session_id,
                &turn.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID,
                None,
                None,
                Some("next-model".to_string()),
                None,
            )
            .await
            .expect("second mid-turn model change is accepted while held");

        drop(reload);
        let submitted = submitted_job(&turn.runtime, &turn.prompt_id)
            .await
            .expect("the held settings swap resumes after admission reopens");
        assert!(submitted.result.is_ok(), "{:?}", submitted.result);
        assert_ne!(submitted.provider_run_id, interim_run_id);
        let new_run = turn.live_run().expect("the final replacement run is live");
        assert_eq!(new_run.id(), submitted.provider_run_id);
        assert_eq!(new_run.model(), "next-model");
        let settings_notices: Vec<String> = turn
            .notices()
            .into_iter()
            .filter(|notice| notice.contains("changed to"))
            .collect();
        assert_eq!(
            settings_notices,
            vec!["Model changed to next-model by you, continuing.".to_string()]
        );
    });
}

/// Row 826: genuine non-reload dispatch failures during a mid-turn settings swap still fail the
/// turn visibly as before.
#[tokio::test]
async fn a_non_reload_settings_swap_failure_still_fails_the_turn_visibly() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let turn =
        RunningSettingsSwapTurn::start_with_config("swap-non-reload-fail", "next-model", config)
            .await;
    let owned = &turn.runtime.owned;
    owned
        .bind_agent_task_run(
            &turn.session_id,
            &turn.agent_id,
            &turn.prompt_id,
            &turn.old_run_id,
        )
        .expect("the turn is an admitted agent task");
    let task = owned
        .durable_state_store
        .agent_turn_or_continuation_task(&turn.session_id, &turn.agent_id, &turn.prompt_id)
        .unwrap()
        .expect("the turn has its task");
    owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Block {
            task: task.task_id,
            prompt: turn.prompt_id.clone(),
            reason: "owner blocked it".into(),
        })
        .unwrap();

    turn.runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.old_run_id)
        .await
        .expect_err("a non-reload continuation failure still returns an error");

    assert!(
        active_prompt(&turn.runtime, &turn.session_id, &turn.agent_id).is_none(),
        "the turn failed and is no longer active"
    );
    let settlement = turn
        .runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&turn.session_id, &turn.agent_id, &turn.prompt_id)
        .expect("settlement event query succeeds")
        .expect("the failed turn has durable settlement history");
    assert_eq!(
        settlement
            .metadata
            .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
            .and_then(serde_json::Value::as_str),
        Some("failed")
    );
    assert!(
        turn.history_texts()
            .iter()
            .any(|entry| entry.contains("The turn could not go on with the new settings")),
        "genuine failure still posts the visible error entry: {:?}",
        turn.history_texts()
    );
}

/// Row 826: step output that arrives after the agent was removed is not a swap point and not an
/// error.
#[tokio::test]
async fn step_output_after_the_agent_was_removed_does_not_swap_or_fail() {
    let turn = RunningSettingsSwapTurn::start("swap-agent-removed", "next-model").await;
    turn.runtime
        .owned
        .agent_store
        .write()
        .remove_session_agents(&turn.session_id);

    let swapped = turn
        .runtime
        .swap_turn_process_at_step_boundary(&turn.session_id, &turn.old_run_id)
        .await
        .expect("a removed agent is not a step-boundary error");
    assert!(!swapped, "nothing is swapped for a removed agent");
}

/// Row 826: if the turn is cancelled while its settings-swap continuation is held for a reload,
/// reopening admission does not dispatch a stale continuation or post a continuing notice.
#[test]
fn a_cancelled_turn_whose_settings_swap_was_held_for_reload_does_not_resume_on_reopen() {
    crate::test_support::isolated_env_test!();
    run_async(async {
        let turn = RunningSettingsSwapTurn::start("swap-reload-cancelled", "next-model").await;
        let reload = crate::hot_reload::ReloadAdmissionClosedForTests::new();

        assert!(turn
            .runtime
            .swap_turn_process_at_step_boundary(&turn.session_id, &turn.old_run_id)
            .await
            .expect("the swap is held for the reload"));
        let session = turn
            .runtime
            .owned
            .session_store
            .get_session(&turn.session_id)
            .expect("session exists");
        turn.runtime
            .owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, &turn.agent_id)
            .expect("cancelling the active prompt succeeds");

        drop(reload);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            turn.runtime
                .owned
                .provider_store
                .drain_finished_structured_prompt_submit_jobs()
                .is_empty(),
            "a cancelling turn must not dispatch the held settings-swap continuation"
        );
        assert!(
            turn.notices()
                .iter()
                .all(|notice| !notice.contains("changed to next-model")),
            "no continuing notice is posted for a cancelled turn: {:?}",
            turn.notices()
        );
    });
}

/// Row 826: a cross-provider `AtTurnEnd` profile change while a settings swap is held for a
/// reload must reuse the live interim run for the current turn's continuation rather than
/// retiring it and launching the new provider mid-turn; the `AtTurnEnd` change takes effect on
/// the next turn.
#[test]
fn a_cross_provider_at_turn_end_change_while_held_keeps_the_interim_run_until_turn_end() {
    crate::test_support::isolated_env_test!();
    run_async(async {
        let turn =
            RunningSettingsSwapTurn::start("swap-reload-at-turn-end-provider", "interim-model")
                .await;
        let reload = crate::hot_reload::ReloadAdmissionClosedForTests::new();

        assert!(turn
            .runtime
            .swap_turn_process_at_step_boundary(&turn.session_id, &turn.old_run_id)
            .await
            .expect("the first swap is held for the reload"));
        let interim_run_id = turn
            .live_run()
            .expect("the interim run was started before admission refused the submit")
            .id()
            .to_string();

        let (_updated, applies) = turn
            .runtime
            .update_agent_profile_as(
                &turn.session_id,
                &turn.agent_id,
                crate::session::DEFAULT_LOCAL_USER_ID,
                Some("dev-stub".to_string()),
                None,
                Some("next-model".to_string()),
                None,
                None,
                super::agent_settings_change::SettingsContext::person(),
            )
            .await
            .expect("cross-provider change while held is accepted as AtTurnEnd");
        assert_eq!(applies, crate::local::SettingsApplies::AtTurnEnd);
        assert!(
            turn.live_run()
                .expect("interim run still exists")
                .settings_stale(),
            "interim run is marked stale for turn end"
        );

        drop(reload);
        let submitted = submitted_job(&turn.runtime, &turn.prompt_id)
            .await
            .expect("the held swap continuation submits on the interim run after reopen");
        assert!(submitted.result.is_ok(), "{:?}", submitted.result);
        assert_eq!(
            submitted.provider_run_id, interim_run_id,
            "AtTurnEnd cross-provider change must reuse the interim run for the current turn"
        );
        let active_run = turn.live_run().expect("interim run remains live");
        assert_eq!(active_run.id(), interim_run_id);
        assert_eq!(active_run.provider(), "slow-structured");
        assert_eq!(active_run.model(), "interim-model");
        assert!(
            active_run.settings_stale(),
            "interim run stays stale so the AtTurnEnd change applies on the next turn"
        );
        let continuing_notices: Vec<String> = turn
            .notices()
            .into_iter()
            .filter(|notice| notice.contains("continuing."))
            .collect();
        assert_eq!(
            continuing_notices,
            vec!["Model changed to interim-model by you, continuing.".to_string()]
        );

        // Once the current turn ends, the next turn retires the stale interim run and launches the
        // AtTurnEnd provider.
        turn.runtime
            .settle_owned_provider_prompt(&turn.session_id, &interim_run_id, true, false, true)
            .await
            .expect("current turn completes");
        assert!(active_prompt(&turn.runtime, &turn.session_id, &turn.agent_id).is_none());
        let next_run_id = turn
            .runtime
            .with_app_side_effect(|app| {
                app.ensure_prompt_provider_run_for_agent(&turn.session_id, &turn.agent_id)
            })
            .await
            .expect("next turn launches on the deferred provider");
        assert_ne!(next_run_id, interim_run_id);
        assert_eq!(
            turn.runtime
                .owned
                .provider_store
                .get_run(&interim_run_id)
                .expect("interim run record exists")
                .state(),
            crate::provider::ProviderRunState::Ended
        );
        let next_run = turn
            .runtime
            .owned
            .provider_store
            .get_run(&next_run_id)
            .expect("next turn run exists");
        assert_eq!(next_run.provider(), "dev-stub");
        assert_eq!(next_run.model(), "next-model");
    });
}

/// Row 826: a leased Claude agent switched while held to an account profile without a held
/// credential (`!can_relaunch_with_held_credential`, `AtTurnEnd`) must reuse its live interim
/// run rather than retiring it and failing the turn mid-turn.
#[test]
fn a_leased_unheld_credential_at_turn_end_change_while_held_reuses_the_interim_run() {
    crate::test_support::isolated_env_test!();
    run_async(async {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config)
            .expect("worker daemon bootstrap should succeed");
        let lease = crate::app::RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                crate::session::DEFAULT_LOCAL_USER_ID,
            )
            .expect("execution lease should be created");
        let leased = crate::app::RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "claude",
                "default",
                Some("interim-model".into()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased claude agent should be created");
        let interim_run = app
            .providers_mut()
            .launch_run_detached(
                crate::provider::LaunchProviderRequest::new(
                    &leased.backing_session_id,
                    "dev-stub",
                    "claude",
                    "default",
                    "interim-model",
                )
                .with_agent_id(&leased.backing_agent_id)
                .with_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID),
            )
            .expect("leased interim run should launch");
        app.update_provider_run_projection(interim_run.clone());
        let prompt_id = app.sessions_mut().reserve_prompt_id();
        let mut active = crate::session::PromptQueueItem::new(
            prompt_id.clone(),
            &leased.backing_attachment_id,
            &leased.backing_agent_id,
            "continue leased claude turn across reload",
            crate::session::PromptStatus::Running,
        );
        active.set_durable_delivery(
            crate::session::DurablePromptDeliveryPhase::Accepted,
            None,
            None,
        );
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(&leased.backing_session_id, active, false)
            .expect("active prompt should be installed")
        else {
            panic!("prompt should start active");
        };
        let app = Arc::new(Mutex::new(app));
        let runtime = super::super::provider_launch_owned_state::owned_runtime_state(&app).await;
        runtime
            .owned
            .provider_run_projection
            .mark_leased_provider_run(interim_run.id());
        runtime.start_work_held_for_reload_on_reopen();
        runtime
            .owned
            .begin_active_prompt_recovery(
                &leased.backing_session_id,
                &leased.backing_agent_id,
                prompt.id(),
            )
            .expect("recovery operation should begin");

        let reload = crate::hot_reload::ReloadAdmissionClosedForTests::new();
        runtime.hold_settings_swap_refused_for_reload(
            &leased.backing_session_id,
            &leased.backing_agent_id,
            super::HeldSettingsSwap {
                prompt_id: prompt.id().to_string(),
                fallback_run_id: interim_run.id().to_string(),
                keeps_native_session: false,
                changes: vec![super::agent_settings_change::SettingChange {
                    field: "model",
                    old: "primary-model".into(),
                    new: "interim-model".into(),
                }],
                by: super::SettingsOrigin::Person,
            },
        );

        // Switch the leased Claude agent to an account profile without a held credential on this
        // worker: `mark_running_process_stale` marks `interim_run` stale and defers it to AtTurnEnd.
        let unheld = runtime
            .owned
            .provider_account_profiles
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                "unheld-account",
            )
            .expect("unauthenticated managed claude profile should be created");
        runtime
            .update_relay_leased_agent_profile(
                &leased.id,
                "claude".into(),
                unheld.profile_id.clone(),
                Some("interim-model".into()),
                None,
                None,
            )
            .await
            .expect("leased profile switch to unheld account is recorded as AtTurnEnd");
        let stale_interim = runtime
            .owned
            .provider_store
            .get_run(interim_run.id())
            .expect("interim run exists");
        assert!(stale_interim.settings_stale());
        let backing_agent = runtime
            .owned
            .agent_store
            .get_agent(&leased.backing_agent_id)
            .expect("backing agent exists");
        assert!(
            !runtime
                .owned
                .can_relaunch_with_held_credential(&stale_interim, &backing_agent),
            "worker does not hold a credential for unheld-account"
        );

        drop(reload);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(current) =
                active_prompt(&runtime, &leased.backing_session_id, &leased.backing_agent_id)
            {
                if current.durable_delivery_provider_run_id() == Some(interim_run.id())
                    && current.durable_delivery_phase()
                        == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                {
                    break;
                }
            }
            if runtime
                .owned
                .provider_store
                .get_run(interim_run.id())
                .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Ended)
            {
                panic!("interim leased run was retired mid-turn despite !can_relaunch_with_held_credential");
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("held swap continuation should reuse the live leased interim run");

        let live_interim = runtime
            .owned
            .provider_store
            .get_run(interim_run.id())
            .expect("interim run exists");
        assert_eq!(
            live_interim.state(),
            crate::provider::ProviderRunState::Running
        );
        assert!(
            live_interim.settings_stale(),
            "interim run stays stale for turn end"
        );
        let current = active_prompt(
            &runtime,
            &leased.backing_session_id,
            &leased.backing_agent_id,
        )
        .expect("turn remains active");
        assert_eq!(current.id(), prompt.id());
        assert_eq!(
            current.durable_delivery_provider_run_id(),
            Some(interim_run.id())
        );
        let history: Vec<String> = runtime
            .owned
            .operational_history_store
            .load_session_history_entries(
                &leased.backing_session_id,
                Some(&leased.backing_agent_id),
            )
            .expect("history loads")
            .into_iter()
            .map(|entry| entry.text)
            .collect();
        assert!(
            history
                .iter()
                .all(|entry| !entry.contains("The turn could not go on with the new settings")),
            "leased turn must not fail mid-turn: {history:?}"
        );
        let continuing_notices: Vec<String> = runtime
            .owned
            .terminal_stream
            .notice_records()
            .into_iter()
            .map(|notice| notice.message)
            .filter(|notice| notice.contains("continuing."))
            .collect();
        assert_eq!(
            continuing_notices,
            vec!["Model changed to interim-model by you, continuing.".to_string()]
        );
    });
}
