use super::super::leased_agent_deadline_tests::worker_with_leased_agent;
use crate::app::RemoteLeaseRuntime;
use crate::transport::relay_peer::{
    LeasedPromptReceiptPhase, LeasedPromptRejection, RelayAgentExecutionProfile,
    RemoteGitTurnContext,
};

/// The worker's program is being replaced when a leased prompt asks for a provider. The home
/// learns that the turn never started, not that the provider's setup is wrong.
#[test]
fn a_leased_prompt_refused_by_a_stopping_worker_never_started() {
    crate::test_support::isolated_env_test!();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let (worker, leased) = worker_with_leased_agent();
            crate::process_spawn::close();

            let refused = worker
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
                .expect_err("a stopping kernel starts no provider")
                .to_string();
            assert!(refused.contains("the kernel is stopping"), "{refused}");

            let leased_agent_id = leased.id.clone();
            let receipt = worker
                .with_app_side_effect(move |app| {
                    RemoteLeaseRuntime::new(app)
                        .leased_prompt_receipt(&leased_agent_id, "home-prompt")
                })
                .await
                .unwrap()
                .expect("the home can ask what became of its prompt");
            assert_eq!(
                receipt.phase,
                LeasedPromptReceiptPhase::AdmissionRejected(LeasedPromptRejection::NotReceived)
            );
        });
}
