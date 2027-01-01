use super::*;
use crate::app::DaemonApp;
use crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase;
use crate::transport::relay_peer::RemoteGitTurnContext;

/// A worker whose account needs a new sign-in refuses the prompt before launching a run and
/// records the rejection, so the home gets a definitive answer instead of an unresolved admission.
#[tokio::test]
async fn leased_prompt_is_rejected_before_launch_when_the_account_needs_sign_in() {
    crate::test_support::isolated_env_test!();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "home-session",
            "home-agent",
            false,
            crate::session::DEFAULT_LOCAL_USER_ID,
        )
        .unwrap();
    let leased = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "codex",
            "default",
            Some("gpt-6-luna".to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let backing_agent = app.agents().get_agent(&leased.backing_agent_id).unwrap();
    let owner = app
        .provider_account_authority_owner_for_agent(&backing_agent)
        .unwrap();
    app.provider_account_profile_registry()
        .mark_logged_out(&owner, "codex", "default")
        .unwrap();
    let profile = crate::transport::relay_peer::RelayAgentExecutionProfile::from(&backing_agent);
    let context = RemoteGitTurnContext {
        home_session_id: lease.home_session_id.clone(),
        home_agent_id: lease.home_agent_id.clone(),
        home_prompt_id: "home-prompt-1".to_string(),
        home_turn_id: "home-turn-1".to_string(),
        source_attachment_id: None,
        workspace_live_sync_mode: None,
        for_a_guest: None,
        prompt_origin: None,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        prompt_summary: "try once more".to_string(),
    };
    let app = std::sync::Arc::new(tokio::sync::Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(app.clone(), 2);
    let error = router
        .relay_submit_leased_prompt(
            &leased.id,
            profile,
            None,
            "try once more",
            "",
            Vec::new(),
            None,
            Some(context),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
            crate::transport::relay_peer::LeasedNativeSkills::default(),
        )
        .await
        .expect_err("an unauthenticated worker account must refuse the prompt");
    assert!(
        matches!(
            &error,
            crate::error::DaemonError::LocalTransport {
                operation: crate::transport::relay_peer::ADMIT_LEASED_PROMPT_ACCOUNT_OPERATION,
                message,
            } if message.contains("is not authenticated")
        ),
        "{error}"
    );
    let app = app.lock().await;
    let receipt = app
        .worker_prompt_receipts
        .get(&leased.id, "home-prompt-1")
        .expect("the refused admission is recorded");
    assert_eq!(
        receipt.receipt.phase,
        WorkerPromptReceiptPhase::Rejected(
            crate::transport::relay_peer::LeasedPromptRejection::AccountUnusable
        ),
        "the account refusal reason travels with the receipt"
    );
    assert!(app
        .providers()
        .get_run_for_agent(&leased.backing_session_id, &leased.backing_agent_id)
        .is_none());
}

/// A Claude replica carries no credentials: its setup-token arrives with the home's per-launch
/// credential, so an unobserved replica is admitted while one known to need sign-in is refused.
#[tokio::test]
async fn unobserved_claude_replica_is_admitted_but_a_signed_out_one_is_refused() {
    crate::test_support::isolated_env_test!();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let registry = app.provider_account_profile_registry();
    let profile = registry
        .materialize_replica(
            owner,
            &crate::account_profile::ProviderAccountMaterialization {
                profile: crate::account_profile::ProviderAccountReplicaMetadata {
                    provider_account_id: None,
                    owner_user_id: owner.into(),
                    provider: "claude".into(),
                    profile_id: "claude-home-replica".into(),
                    label: "Home account".into(),
                    origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                    is_default: false,
                },
                files: Vec::new(),
                generated_at_ms: 1,
            },
        )
        .unwrap();
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease("home-kernel", "home-session", "home-agent", false, owner)
        .unwrap();
    let leased = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "claude",
            &profile.profile_id,
            Some("claude-haiku-5-5".to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    RemoteLeaseRuntime::new(&mut app)
        .require_leased_prompt_account(&leased.id)
        .expect("an unobserved Claude replica waits for the home's launch credential");
    registry
        .mark_logged_out(owner, "claude", &profile.profile_id)
        .unwrap();
    let error = RemoteLeaseRuntime::new(&mut app)
        .require_leased_prompt_account(&leased.id)
        .expect_err("a Claude replica that needs sign-in refuses the prompt");
    assert!(error.to_string().contains("not authenticated"), "{error}");
}
