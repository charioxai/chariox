use super::super::leased_agent_deadline_tests::worker_with_leased_agent;
use super::*;
use crate::session::PromptStatus;
use crate::transport::relay_peer::{RelayAgentExecutionProfile, RemoteGitTurnContext};
use std::time::Duration;

async fn offer(
    worker: &KernelRuntimeState,
    leased: &crate::execution_lease::LeasedAgent,
    home_prompt_id: &str,
) -> String {
    worker
        .submit_relay_leased_prompt(
            &leased.id,
            RelayAgentExecutionProfile {
                provider: leased.provider.clone(),
                account_profile: leased.account_profile.clone(),
                // It runs in a terminal, ignores Ctrl-C and says nothing.
                model: Some("controlled-cancel-idle".into()),
                effort: leased.effort.clone(),
                service_tier: None,
            },
            None,
            home_prompt_id,
            "",
            Vec::new(),
            None,
            Some(RemoteGitTurnContext {
                home_session_id: "home-session".into(),
                home_agent_id: "home-agent".into(),
                home_prompt_id: home_prompt_id.into(),
                home_turn_id: home_prompt_id.into(),
                source_attachment_id: None,
                workspace_live_sync_mode: None,
                for_a_guest: None,
                prompt_origin: None,
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                prompt_summary: home_prompt_id.into(),
            }),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
            Default::default(),
        )
        .await
        .expect("the worker takes the prompt")
        .0
}

fn active(
    worker: &KernelRuntimeState,
    leased: &crate::execution_lease::LeasedAgent,
) -> Option<crate::session::PromptQueueItem> {
    let session = worker
        .owned
        .session_store
        .get_session(&leased.backing_session_id)
        .unwrap();
    worker
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &leased.backing_agent_id)
}

/// Row 2029: the one interrupt of a stop can get lost, and a repeated stop sends no other.
#[tokio::test]
async fn a_leased_turn_ends_although_its_provider_does_not_heed_the_stop() {
    let (worker, leased) = worker_with_leased_agent();
    let pump = worker.clone();
    let pump = tokio::spawn(async move { pump.run_provider_output_pump().await });
    let run = offer(&worker, &leased, "stopped").await;
    let ready = worker
        .owned
        .provider_store
        .get_run(&run)
        .unwrap()
        .working_directory()
        .expect("the provider has a folder")
        .join("controlled-cancel-ready");
    tokio::time::timeout(Duration::from_secs(20), async {
        while !ready.exists() || active(&worker, &leased).is_none_or(|p| p.delivery_pending()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the provider works on the prompt and ignores Ctrl-C");

    // As the home does, which asks again until the turn is over.
    for _ in 0..3 {
        let stopped = worker
            .cancel_relay_leased_prompt(&leased.id, "stopped", &run)
            .await
            .expect("the worker takes the stop");
        assert_eq!(stopped.prompt.status(), PromptStatus::Cancelling);
    }
    tokio::time::timeout(Duration::from_secs(20), async {
        while active(&worker, &leased).is_some() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the stopped turn ends");
    assert!(
        !worker
            .with_app_side_effect({
                let run = run.clone();
                move |app| app.pty().has_process(&run)
            })
            .await,
        "its provider's process is gone"
    );
    let over = worker
        .cancel_relay_leased_prompt(&leased.id, "stopped", &run)
        .await
        .expect_err("the home learns that nothing is left to stop");
    assert!(over.is_no_active_prompt(), "{over}");

    let next = offer(&worker, &leased, "next").await;
    assert_ne!(next, run, "the next message gets a provider of its own");
    // The message waits in the queue while its provider starts.
    tokio::time::timeout(Duration::from_secs(20), async {
        while active(&worker, &leased).is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the next message starts");
    assert_eq!(active(&worker, &leased).unwrap().prompt(), "next");
    pump.abort();
}
