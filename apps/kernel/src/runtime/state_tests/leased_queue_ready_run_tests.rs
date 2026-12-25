//! Row 1893: a leased prompt is queued for a run that is still starting, and the run becomes ready
//! before the prompt is in the queue. Nobody else starts it then.

use super::*;
use crate::provider::ProviderRunState;

#[tokio::test]
async fn a_leased_prompt_starts_when_its_run_became_ready_while_it_was_queued() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    // The launch's own ready step stays away: the hook below stands for it.
    config.provider_runtime_init_delay_ms = 3_600_000;
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let lease = crate::app::RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "home-session",
            "home-agent",
            false,
            crate::session::DEFAULT_LOCAL_USER_ID,
        )
        .unwrap();
    let leased = crate::app::RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            Some("first-model".into()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        4,
    );
    let runtime = router.runtime_state();

    // The run becomes ready now. Its look into the queue finds nothing: the prompt is not there.
    let logs = crate::logging::capture::start();
    let owned = runtime.owned.clone();
    let agent_id = leased.backing_agent_id.clone();
    crate::app::BEFORE_QUEUE_COMMIT.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move |run_id| {
            assert_eq!(
                owned.provider_store.get_run(run_id).unwrap().state(),
                ProviderRunState::Starting
            );
            let run = owned.provider_store.mark_run_running(run_id).unwrap();
            owned.log_ready_run_queue_look(&run, &agent_id);
        }));
    });
    let (_, outcome) = runtime
        .submit_relay_leased_prompt(
            &leased.id,
            crate::transport::relay_peer::RelayAgentExecutionProfile {
                provider: leased.provider.clone(),
                account_profile: leased.account_profile.clone(),
                model: leased.model.clone(),
                effort: leased.effort.clone(),
                service_tier: None,
            },
            None,
            "Work on the request",
            "",
            Vec::new(),
            None,
            None,
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
            crate::transport::relay_peer::LeasedNativeSkills::default(),
        )
        .await
        .expect("the worker takes the prompt");
    let crate::session::PromptSubmissionOutcome::Queued { prompt } = outcome else {
        panic!("the prompt is queued for the starting run: {outcome:?}");
    };

    let started = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let session = runtime
                .owned
                .session_store
                .get_session(&leased.backing_session_id)
                .unwrap();
            let (active, queued) = runtime
                .owned
                .prompt_state_owner
                .state_parts(&session, &leased.backing_agent_id);
            if queued.is_empty() {
                return active;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the queued prompt starts although the run was ready before it was queued");
    assert_eq!(
        started.map(|active| active.prompt().to_string()).as_deref(),
        Some(prompt.prompt()),
        "it starts as the agent's turn"
    );

    // The record alone tells this case from a prompt that was already waiting.
    let records = logs.records();
    let record = |message: &str| {
        records
            .iter()
            .find(|record| record.contains(message) && record.contains(&leased.backing_agent_id))
            .unwrap_or_else(|| panic!("no record says: {message}"))
    };
    assert!(
        record("ready provider run looks into its agent's queue").contains("\"queued_prompts\":0")
    );
    assert!(
        record("leased prompt was queued for a run that is ready already")
            .contains(&format!("\"prompt_id\":\"{}\"", prompt.id()))
    );
}
