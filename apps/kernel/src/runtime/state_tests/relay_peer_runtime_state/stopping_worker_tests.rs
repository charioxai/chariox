use super::super::leased_agent_deadline_tests::worker_with_leased_agent;
use super::super::provider_turn_admission::provider_memory_wait_reason;
use super::super::KernelRuntimeState;
use crate::error::DaemonError;
use crate::execution_lease::LeasedAgent;
use crate::provider::ProviderRunState;
use crate::transport::relay_peer::{
    LeasedPromptReceipt, LeasedPromptReceiptPhase, LeasedPromptRejection,
    RelayAgentExecutionProfile, RemoteGitTurnContext,
};

/// The worker's program is being replaced when a leased prompt asks for a provider. The message is
/// not lost and need not be sent again by hand: it waits, and the next program takes it.
#[test]
fn a_leased_prompt_refused_by_a_stopping_worker_waits_and_is_taken_later() {
    crate::test_support::isolated_env_test!();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let (worker, leased) = worker_with_leased_agent();
            crate::process_spawn::close();
            let refused = offer(&worker, &leased)
                .await
                .expect_err("a stopping kernel starts no provider");
            let why = provider_memory_wait_reason(&refused).expect("the home keeps the message");
            assert!(why.starts_with("Waiting for "), "{why}");
            assert!(!why.contains("memory"), "{why}");
            let receipt = receipt(&worker, &leased).await;
            assert_eq!(receipt.phase, LeasedPromptReceiptPhase::WaitingForMemory);
            assert!(receipt.worker_provider_run_id.is_empty());

            crate::process_spawn::reopen();
            offer(&worker, &leased)
                .await
                .expect("the same message is taken once the worker is back");
            assert_eq!(
                self::receipt(&worker, &leased).await.phase,
                LeasedPromptReceiptPhase::Active
            );
        });
}

/// A person who stops the waiting message ends it for good: the next program does not take it.
#[test]
fn a_stopped_leased_prompt_is_not_taken_by_the_next_program() {
    crate::test_support::isolated_env_test!();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let (worker, leased) = worker_with_leased_agent();
            crate::process_spawn::close();
            offer(&worker, &leased)
                .await
                .expect_err("a stopping kernel starts no provider");
            let stopped = worker
                .cancel_relay_leased_prompt(&leased.id, "home-prompt", "no-run")
                .await
                .expect_err("no turn runs");
            assert!(stopped.is_no_active_prompt(), "{stopped}");
            // The refused start left the record of its run, which has ended.
            let runs = || {
                let mut runs = worker
                    .owned
                    .provider_store
                    .list_runs()
                    .iter()
                    .map(|run| (run.id().to_string(), run.state()))
                    .collect::<Vec<_>>();
                runs.sort_by(|left, right| left.0.cmp(&right.0));
                runs
            };
            let before = runs();
            assert!(
                before
                    .iter()
                    .all(|(_, state)| *state == ProviderRunState::Ended),
                "{before:?}"
            );

            crate::process_spawn::reopen();
            let refused = offer(&worker, &leased)
                .await
                .expect_err("a stopped message does not run");
            assert!(
                refused.to_string().contains("fences this home prompt"),
                "{refused}"
            );
            assert_eq!(runs(), before, "a stopped message starts no provider");
            assert_eq!(
                receipt(&worker, &leased).await.phase,
                LeasedPromptReceiptPhase::AdmissionRejected(LeasedPromptRejection::NotReceived)
            );
        });
}

async fn receipt(worker: &KernelRuntimeState, leased: &LeasedAgent) -> LeasedPromptReceipt {
    worker
        .query_relay_leased_prompt_receipt(&leased.id, "home-prompt")
        .await
        .unwrap()
        .expect("the home can ask what became of its prompt")
}

async fn offer(
    worker: &KernelRuntimeState,
    leased: &LeasedAgent,
) -> Result<(String, crate::session::PromptSubmissionOutcome), DaemonError> {
    worker
        .submit_relay_leased_prompt(
            &leased.id,
            RelayAgentExecutionProfile {
                provider: leased.provider.clone(),
                account_profile: leased.account_profile.clone(),
                model: leased.model.clone(),
                effort: leased.effort.clone(),
                service_tier: None,
            },
            None,
            "say hello",
            "",
            Vec::new(),
            None,
            Some(RemoteGitTurnContext {
                home_session_id: "home-session".into(),
                home_agent_id: "home-agent".into(),
                home_prompt_id: "home-prompt".into(),
                home_turn_id: "home-prompt".into(),
                source_attachment_id: None,
                workspace_live_sync_mode: None,
                for_a_guest: None,
                prompt_origin: None,
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                prompt_summary: "say hello".into(),
            }),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
            Default::default(),
        )
        .await
}
