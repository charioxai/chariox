//! Row 741: a turn that ends while a planned reload holds admission closed must not cancel the
//! prompt queued behind it. It stays queued for the next kernel, or for this one when the reload
//! opens admission again.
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
    assert!(crate::hot_reload::queues_held_for_reload_for_tests()
        .contains(&(session.id().to_string(), agent.id().to_string())));
    // The reload opens admission again (refused or spoiled): the held queue is taken to start.
    drop(reload);
    assert!(!crate::hot_reload::queues_held_for_reload_for_tests()
        .contains(&(session.id().to_string(), agent.id().to_string())));
}
