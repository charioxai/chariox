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

/// The deferred path: a queued prompt carrying inbox wakes is promoted on a structured run and
/// submitted after the completion returns, without the admission it was promoted under. A reload
/// that closes admission in between refuses the submit; the prompt stays the agent's active turn
/// and is submitted when the reload opens admission again.
#[tokio::test]
async fn a_promoted_prompt_whose_submit_a_reload_refused_is_submitted_after_admission_reopens() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    use crate::session::{PromptQueueItem, PromptStatus, PromptSubmissionOutcome};
    let worktree = crate::test_support::TestWorktree::new("prompt-reload-refused-submit");
    let mut app = crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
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

    // The reload closes admission between the promotion and the submit; the settlement then
    // submits as it does after any completion.
    let reload = crate::hot_reload::ReloadAdmissionClosedForTests::new();
    let refused = runtime
        .enqueue_prompt_dispatch_after_liveness(&dispatch, &runtime.owned)
        .await
        .expect_err("the closed admission refuses the submit");
    assert!(crate::hot_reload::refused_for_reload(&refused), "{refused}");
    // As the settlement does after a deferred submit fails.
    let _ = runtime
        .fail_prompt_dispatch(dispatch.clone(), refused)
        .await;
    let active_prompt = || {
        runtime.owned.prompt_state_owner.active_prompt_for_agent(
            &runtime
                .owned
                .session_store
                .get_session(session.id())
                .expect("session state should exist"),
            agent.id(),
        )
    };
    let held_prompt = active_prompt().expect("the promoted prompt is not cancelled");
    assert_eq!(held_prompt.id(), queued.id());
    assert_eq!(
        held_prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
        "a successor's restart recovery dispatches it"
    );
    let held = crate::hot_reload::HeldForReload {
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
        refused_prompt_id: Some(queued.id().to_string()),
    };
    assert!(crate::hot_reload::held_for_reload_for_tests().contains(&held));

    // The reload opens admission again: the held prompt reaches the provider.
    drop(reload);
    let submitted = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(job) = runtime
                .owned
                .provider_store
                .drain_finished_structured_prompt_submit_jobs()
                .into_iter()
                .find(|job| job.prompt_id == queued.id())
            {
                break job;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the held prompt is submitted after admission reopens");
    assert_eq!(submitted.provider_run_id, provider_run.id());
    assert!(submitted.result.is_ok());
    assert_eq!(
        active_prompt().map(|prompt| prompt.id().to_string()),
        Some(queued.id().to_string())
    );
}
