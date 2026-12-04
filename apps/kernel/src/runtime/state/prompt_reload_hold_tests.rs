//! Row 741: a turn that ends while a planned reload holds admission closed must not cancel the
//! prompt queued behind it. It waits for the next kernel, or for this one when the reload opens
//! admission again.
use std::sync::Arc;
use tokio::sync::Mutex;

#[tokio::test]
async fn a_turn_ending_while_a_reload_holds_admission_keeps_the_queued_prompt() {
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
        refused_prompt_id: None,
    };
    assert!(crate::hot_reload::held_for_reload_for_tests().contains(&held));
    // The reload opens admission again (refused or spoiled): the held queue is taken to start.
    drop(reload);
    assert!(!crate::hot_reload::held_for_reload_for_tests().contains(&held));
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
#[tokio::test]
async fn a_promoted_prompt_whose_submit_a_reload_refused_is_submitted_after_admission_reopens() {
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
        refused_prompt_id: Some(queued_id.clone()),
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
    let turn = active_prompt(&successor, &session_id, &agent_id)
        .expect("the person's message is the agent's turn");
    assert_eq!(turn.id(), queued.id());
    assert_eq!(turn.prompt(), "the message queued with a wake");
}

#[tokio::test]
async fn a_promoted_prompt_whose_submit_a_committed_reload_refused_reaches_the_next_kernel() {
    let promoted = a_promoted_prompt_with_its_submit_due("prompt-reload-committed-submit").await;
    refused_by_a_reload(&promoted).await.commit();
    assert_the_next_kernel_submits_the_message(promoted).await;
}

/// The reload commits while the submit is still preparing, before it reaches the provider's
/// mailbox: the shutdown aborts the suspended dispatch, and nothing refused it.
#[tokio::test]
async fn a_reload_committing_while_a_promoted_prompt_prepares_its_submit_leaves_it_to_the_next_kernel(
) {
    let promoted = a_promoted_prompt_with_its_submit_due("prompt-reload-preparing-submit").await;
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
