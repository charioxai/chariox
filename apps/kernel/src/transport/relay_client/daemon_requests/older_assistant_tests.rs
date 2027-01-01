// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Cross-machine owner consent for forwarded requests: an agent of the owner on another machine
//! acts on a timer or on the owner's words, and never once a guest wrote to it.
use super::*;
use chariox_relay::protocol::RelayKernelPresence;
use serde_json::json;

struct Target {
    router: CommandRouter,
    owner: String,
    session: String,
    agent: String,
    run: String,
    _root: crate::test_support::TestWorktree,
}

impl Target {
    fn new() -> Self {
        let root = crate::test_support::TestWorktree::new("forwarded-consent");
        let mut config = crate::DaemonConfig::for_tests();
        config.user_config_path = root.path().join("config.toml");
        config.user_config.providers.default = Some("dev-stub".into());
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(root.session_request())
            .unwrap();
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "model",
                )
                .with_agent_id(agent.id()),
            )
            .unwrap();
        app.update_provider_run_projection(run.clone());
        let run = run.id().to_string();
        Self {
            owner: session.owner_user_id().to_string(),
            session: session.id().to_string(),
            agent: agent.id().to_string(),
            run,
            router: CommandRouter::with_interactive_capacity(
                Arc::new(tokio::sync::Mutex::new(app)),
                8,
            ),
            _root: root,
        }
    }

    async fn passed_on(
        &self,
        on_behalf_of: &crate::local::OnBehalfOf,
        request: &Value,
    ) -> Result<Value, (String, String, bool)> {
        let outcome = dispatch_on_behalf_of(
            &self.router,
            &AtomicU64::new(1),
            KernelCaller::for_relay_request(Some(RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "paired-gateway".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(self.owner.clone()),
                public_key_thumbprint: None,
            }))
            .with_connection_class(crate::local::KernelConnectionClass::Terminal),
            serde_json::from_value(request.clone()).unwrap(),
            Some(format!("fwd-{:016x}", rand::random::<u64>())),
            &CommandResultCache::default(),
            on_behalf_of,
            "paired-gateway-key",
        )
        .await;
        match outcome {
            RelayDispatchOutcome::Response(value) => Ok(value),
            RelayDispatchOutcome::RelayError(error) => {
                Err((error.code, error.message, error.retryable))
            }
        }
    }

    fn sign_in_to_cloud(&self) {
        let state = self.router.runtime_state();
        let mut config = state.owned.config_projection.snapshot();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            relay_url: "wss://relay.example.test".into(),
            user_id: self.owner.clone(),
            realm_id: "test".into(),
            ..Default::default()
        });
        state.owned.config_projection.update(config);
    }

    fn is_signed_in_to_cloud(&self) -> bool {
        self.router
            .runtime_state()
            .owned
            .config_projection
            .snapshot()
            .cloud_relay
            .is_some()
    }

    fn use_process_memory_vault(&self) {
        let state = self.router.runtime_state();
        let mut config = state.owned.config_projection.snapshot();
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::ProcessMemory;
        state.owned.config_projection.update(config);
    }

    fn the_owner_writes(&self) {
        let state = self.router.runtime_state();
        let session = state
            .owned
            .session_store
            .get_session(&self.session)
            .unwrap();
        let mut turn = crate::session::PromptQueueItem::new(
            format!("turn-{:016x}", rand::random::<u64>()),
            "owners-client",
            &self.agent,
            "Do this on the other machine.",
            crate::session::PromptStatus::Running,
        );
        turn.mark_written_by(
            crate::session::PromptWriter::Person,
            crate::session::unix_epoch_ms(),
        );
        let _ = state.owned.complete_local_prompt_without_advance(
            &self.session,
            &self.agent,
            Some(&self.run),
        );
        state
            .owned
            .prompt_state_owner
            .submit_prompt_of_stopped_start(&session, turn)
            .unwrap();
    }

    fn a_guest_writes(&self) {
        self.router
            .runtime_state()
            .note_someone_writes(
                &self.session,
                &self.agent,
                Ok((crate::session::PromptWriter::Guest, None)),
            )
            .expect("the turn runs");
    }

    fn says_about_its_agent(&self, request: &Value) -> crate::local::OnBehalfOf {
        let state = self.router.runtime_state();
        let mut own = state.owned.config_projection.snapshot();
        own.daemon_id = "laptop".into();
        let target = RelayKernelPresence {
            kernel_id: "desk".into(),
            machine_id: "machine-desk".into(),
            machine_alias: None,
            relay_alias: None,
            kernel_alias: None,
            available_providers: vec![],
            provider_accounts: vec![],
            capabilities: vec!["kernel_gateway_v1".into()],
            accepting_remote_leases: false,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: "key-desk".into(),
            local_protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
            kernel_started_at_ms: None,
        };
        crate::runtime::kernel_gateway::on_behalf_of_for_forward(
            &own,
            &crate::runtime::kernel_gateway::Origin {
                grant_id: format!("reach:{}", self.run),
                harness: "claude".into(),
                background_work: None,
            },
            &serde_json::from_value(request.clone()).unwrap(),
            &target,
            &state,
        )
    }
}

/// The owner's agent on another machine works on a timer or on the owner's words with no card.
/// Once a guest writes to it, it is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owners_agent_on_another_machine_acts_on_a_timer_too_and_never_for_a_guest() {
    crate::test_support::isolated_env_test!();
    let (origin, target) = (Target::new(), Target::new());
    let sign_out = json!({"LogoutCloudRelay":{}});
    let says = || origin.says_about_its_agent(&sign_out);

    let on_a_timer = says();
    assert!(!on_a_timer.person_asked);
    origin.the_owner_writes();
    for asked in [on_a_timer, says()] {
        assert_eq!(asked.owners_consent, Some(true));
        target.sign_in_to_cloud();
        let done = target.passed_on(&asked, &sign_out).await;
        assert_eq!(done.unwrap(), json!("CloudRelayLoggedOut"));
        assert!(!target.is_signed_in_to_cloud());
    }

    origin.a_guest_writes();
    target.sign_in_to_cloud();
    let refused = target.passed_on(&says(), &sign_out).await.unwrap_err();
    assert_eq!(
        refused.1,
        "A guest asked for this. It is done as soon as the owner asks for it."
    );
    assert!(target.is_signed_in_to_cloud());
}

/// The owner's agent on another machine may change the Vault on a timer or on the owner's words
/// with no card, and never once a guest wrote to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owners_agent_on_another_machine_changes_the_vault_on_a_timer_too_and_never_for_a_guest(
) {
    crate::test_support::isolated_env_test!();
    std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");
    let (origin, target) = (Target::new(), Target::new());
    target.use_process_memory_vault();
    let delete_secret = json!({"DeleteCredentialSecret":{
        "session_id": null, "agent_id": null, "key": "VAULT_CONSENT_TEST"
    }});
    let says = || origin.says_about_its_agent(&delete_secret);

    let on_a_timer = says();
    assert!(!on_a_timer.person_asked);
    origin.the_owner_writes();
    for asked in [on_a_timer, says()] {
        assert_eq!(asked.owners_consent, Some(true));
        let done = target.passed_on(&asked, &delete_secret).await;
        assert_eq!(
            done.unwrap(),
            json!({"CredentialSecretDeleted":{"key":"VAULT_CONSENT_TEST"}})
        );
    }

    origin.a_guest_writes();
    let refused = target.passed_on(&says(), &delete_secret).await.unwrap_err();
    assert_eq!(
        refused.1,
        "A guest asked for this. It is done as soon as the owner asks for it."
    );
}

/// Row 2782: forwarded debug bundle export is open to any owner's agent when `owners_consent` is
/// `Some(true)` (both ordinary Room agent and Assistant), and stays refused when `owners_consent`
/// is `Some(false)` or absent (`None`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2782_forwarded_debug_bundle_allows_owners_agent_only_with_owners_consent() {
    crate::test_support::isolated_env_test!();
    let (origin, target) = (Target::new(), Target::new());
    let request = json!({"ExportDebugBundle":{
        "session_id": target.session, "bundle_label": null, "limit": 1
    }});
    origin.the_owner_writes();
    let base = origin.says_about_its_agent(&request);
    assert_eq!(base.owners_consent, Some(true));
    for assistant in [false, true] {
        let mut allowed = base.clone();
        allowed.assistant = assistant;
        let got = target.passed_on(&allowed, &request).await;
        assert!(
            got.is_ok(),
            "debug bundle with owners_consent=Some(true) (assistant={assistant}) must succeed: {got:?}"
        );
        for refused_consent in [Some(false), None] {
            let mut denied = base.clone();
            denied.assistant = assistant;
            denied.owners_consent = refused_consent;
            let got = target.passed_on(&denied, &request).await;
            assert!(
                got.is_err(),
                "debug bundle with owners_consent={refused_consent:?} (assistant={assistant}) must stay refused: {got:?}"
            );
        }
    }
}

/// A guest's words do not leave the agent's machine to change a Vault or Cloud sign-in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guests_words_change_no_vault_and_no_sign_in_on_another_machine() {
    crate::test_support::isolated_env_test!();
    let origin = Target::new();
    let state = origin.router.runtime_state();
    let leaves = |grant_id: String, request: &Value| {
        let sender = crate::runtime::kernel_gateway::Origin {
            grant_id,
            harness: "claude".into(),
            background_work: None,
        };
        let request = serde_json::from_value(request.clone()).unwrap();
        state
            .admit_forwarded_request(&sender, &request)
            .map_err(|error| error.to_string())
    };
    let agent = || format!("reach:{}", origin.run);
    let changes = [
        json!({"LogoutCloudRelay":{}}),
        json!({"DeleteCredentialSecret":{
            "session_id": null, "agent_id": null, "key": "VAULT_CONSENT_TEST"
        }}),
    ];
    for change in &changes {
        leaves(agent(), change).expect("owner's agent on a timer passes");
    }
    origin.the_owner_writes();
    for change in &changes {
        leaves(agent(), change).expect("owner's agent on the owner's words passes");
    }
    origin.a_guest_writes();
    for change in &changes {
        let refused = leaves(agent(), change).unwrap_err();
        assert!(
            refused.contains("A guest asked for this"),
            "{change}: {refused}"
        );
    }
    for change in &changes {
        let refused = leaves("reach:ended-run".into(), change).unwrap_err();
        assert!(refused.contains("stopped"), "{change}: {refused}");
    }
}

/// A card on another machine cannot be answered while a guest's turn runs on the origin machine
/// (refused both when leaving the origin gateway and on the target kernel), and can be answered
/// once the owner's own turn runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_card_on_another_machine_is_not_answered_while_a_guests_turn_runs() {
    crate::test_support::isolated_env_test!();
    let (origin, target) = (Target::new(), Target::new());
    let card_id = "cross-machine-guest-card-1";
    let card = crate::runtime::interaction::RuntimeInteraction::new(
        card_id,
        target.agent.as_str(),
        crate::runtime::interaction::RuntimeInteractionKind::Permission,
        crate::runtime::interaction::RuntimeInteractionLevel::Critical,
        Some("Allow edit?".into()),
        "Edit the draft?",
        vec![
            crate::runtime::interaction::RuntimeInteractionChoice::new(
                "allow",
                "Allow once",
                "allow",
                None,
            ),
            crate::runtime::interaction::RuntimeInteractionChoice::new(
                "deny", "Deny", "deny", None,
            ),
        ],
        None,
        None,
        None,
    );
    let mut reply = target
        .router
        .runtime_state()
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &target.session,
            card,
        )
        .await
        .expect("raise interaction card on target machine");

    let respond = json!({
        "RespondToInteraction": {
            "session_id": target.session,
            "interaction_id": card_id,
            "choice_id": "allow"
        }
    });
    let sender = crate::runtime::kernel_gateway::Origin {
        grant_id: format!("reach:{}", origin.run),
        harness: "claude".into(),
        background_work: None,
    };
    let parsed_request: crate::local::LocalDaemonRequest =
        serde_json::from_value(respond.clone()).unwrap();

    // 1. While a guest's turn runs on origin, answering target's card is refused on both sides.
    origin.a_guest_writes();
    let guest_leaves = origin
        .router
        .runtime_state()
        .admit_forwarded_request(&sender, &parsed_request)
        .expect_err("origin gateway must refuse forwarding RespondToInteraction on a guest turn");
    assert!(
        guest_leaves.to_string().contains("A guest asked for this"),
        "{guest_leaves}"
    );
    let guest_says = origin.says_about_its_agent(&respond);
    assert_eq!(guest_says.owners_consent, Some(false));
    let guest_target = target
        .passed_on(&guest_says, &respond)
        .await
        .expect_err("target kernel must refuse RespondToInteraction with owners_consent=false");
    assert!(
        guest_target.1.contains("A guest asked for this")
            || guest_target.1.contains("person")
            || guest_target.1.contains("owner"),
        "{guest_target:?}"
    );
    assert!(
        reply.try_recv().is_err(),
        "card on target must still be unanswered after guest-turn refusal"
    );

    // 2. Once the owner's turn runs on origin, forwarding is admitted and answers target's card.
    origin.the_owner_writes();
    origin
        .router
        .runtime_state()
        .admit_forwarded_request(&sender, &parsed_request)
        .expect("origin gateway must admit RespondToInteraction on an owner turn");
    let owner_says = origin.says_about_its_agent(&respond);
    assert_eq!(owner_says.owners_consent, Some(true));
    target
        .passed_on(&owner_says, &respond)
        .await
        .expect("target kernel must accept RespondToInteraction from owner's turn");
    let resolution = reply
        .await
        .expect("card on target must resolve after owner turn answers");
    assert_eq!(resolution.choice_id, "allow");
}
