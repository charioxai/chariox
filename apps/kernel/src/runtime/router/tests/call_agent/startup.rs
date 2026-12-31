// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A refused provider launch must be distinguishable from ordinary startup on the phone.
use super::*;
use crate::account_profile::ProviderAccountAuthState;

const OWNER: &str = crate::session::DEFAULT_LOCAL_USER_ID;
const CLAUDE: (&str, &str) = ("claude", "claude-fable-5");

fn select(harness: &LocalRouterTestHarness, provider: &str, model: &str, profile: String) {
    harness
        .dispatch(LocalDaemonRequest::Call(CallRequest {
            command: policy_with(crate::calls::CallAgentChoice {
                provider: provider.into(),
                model: model.into(),
                account_id: Some(profile),
                system_prompt_additions: None,
            }),
        }))
        .unwrap();
    let state = harness.runtime_state();
    harness.block_on_test_task(state.reconcile_calls(ModemSignal::Modems));
}

fn reason(harness: &LocalRouterTestHarness) -> String {
    let LocalDaemonResponse::Call {
        result: CallResult::Status { status },
    } = harness
        .dispatch(LocalDaemonRequest::Call(CallRequest {
            command: CallCommand::Status,
        }))
        .unwrap()
    else {
        panic!("phone status")
    };
    unavailable_reason(&status)
}

#[test]
fn locked_start_names_the_phone_and_keeps_the_existing_unlock_action() {
    crate::test_support::isolated_env_test!();
    let dir = crate::test_support::TestTempDir::new("phone-startup");
    let vault = dir.path().join("vault.json");
    let mut config = phone_config();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    config.user_config.credential_vault.unlock_policy =
        crate::config::CredentialVaultUnlockPolicy::Always;
    let harness = LocalRouterTestHarness::with_config(config.clone());
    let registry = harness.with_app(|app| app.provider_account_profile_registry());
    let profile = registry.create_managed(OWNER, "claude", "Private").unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        &format!("test-{}", rand::random::<u64>()),
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    crate::provider::store_provider_account_credential(
        &config,
        OWNER,
        "claude",
        &profile.profile_id,
        "test-only",
        false,
    )
    .unwrap();
    crate::test_support::authenticate_provider_account(
        &registry,
        OWNER,
        "claude",
        &profile.profile_id,
    )
    .unwrap();
    select(&harness, "claude", "claude-fable-5", profile.profile_id);
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    crate::secret::clear_vault_secret_process_cache().unwrap();

    let state = harness.runtime_state();
    let bound = state.calls().call_agent_ref().unwrap();
    let warm = harness.spawn_test_task(async move { state.warm_call_agent(None).await });
    let deadline = Instant::now() + Duration::from_secs(8);
    let interaction_id = loop {
        let LocalDaemonResponse::PersonInbox { cards, .. } = harness
            .dispatch(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
            .unwrap()
        else {
            panic!("expected the owner's inbox");
        };
        if let Some(request) = cards.iter().find(|card| {
            card.session_id == bound.session_id
                && matches!(&card.body, PersonInboxCardBody::NeedsYou { interaction }
                    if interaction.card_type() == "vault_unlock" && interaction.choice("unlock_kernel").is_some())
        }) {
            break request.card_id.clone();
        }
        assert!(
            !warm.is_finished() && Instant::now() < deadline,
            "missing owner action: {}",
            reason(&harness)
        );
        harness.block_on_test_task(async { tokio::time::sleep(Duration::from_millis(10)).await });
    };
    let expected = "Unlock the Vault on this phone to start the call agent.";
    assert_eq!(reason(&harness), expected);
    harness
        .dispatch(LocalDaemonRequest::RespondToInteraction(
            RespondToInteractionRequest {
                session_id: bound.session_id,
                interaction_id,
                choice_id: "cancel".into(),
                custom_reply: None,
                username: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
            },
        ))
        .unwrap();
    assert!(harness.block_on_test_task(warm).unwrap().is_err());
    assert_eq!(reason(&harness), expected);
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&vault)
            .unwrap()
            .unlocked
    );
}

fn failed_start(
    (provider, model): (&str, &str),
    auth: Option<ProviderAccountAuthState>,
    check: impl FnOnce(&str),
) {
    let harness = LocalRouterTestHarness::with_config(phone_config());
    let registry = harness.with_app(|app| app.provider_account_profile_registry());
    let profile = registry.create_managed(OWNER, provider, "Private").unwrap();
    let id = &profile.profile_id;
    crate::test_support::authenticate_provider_account(&registry, OWNER, provider, id).unwrap();
    select(&harness, provider, model, id.clone());
    match auth {
        None => {
            registry.remove_registration(OWNER, provider, id).unwrap();
        }
        Some(ProviderAccountAuthState::Authenticated) => {
            crate::test_support::exhaust_provider_account(
                &registry,
                OWNER,
                provider,
                id,
                crate::session::unix_epoch_ms() + 600_000,
            )
            .unwrap();
        }
        Some(state) => {
            registry
                .update_observation(OWNER, provider, id, state, None, None, None, None)
                .unwrap();
        }
    }
    let runtime = harness.runtime_state();
    let seen = runtime.calls().changes().sequence();
    assert!(harness
        .block_on_test_task(runtime.warm_call_agent(None))
        .is_err());
    check(&reason(&harness));
    assert!(runtime.calls().changes().sequence() > seen);
    harness
        .dispatch(LocalDaemonRequest::Call(CallRequest {
            command: policy_with(stub_choice()),
        }))
        .unwrap();
    assert!(reason(&harness).contains("getting ready"));
}

#[test]
fn removed_account() {
    crate::test_support::isolated_env_test!();
    failed_start(CLAUDE, None, |got| {
        assert_eq!(
            got,
            "The selected account is unavailable. Choose another account in Phone settings."
        );
    });
}

#[test]
fn unverified_account() {
    crate::test_support::isolated_env_test!();
    failed_start(CLAUDE, Some(ProviderAccountAuthState::Unknown), |got| {
        assert_eq!(
            got,
            "The selected account hasn’t been verified. Check it in Accounts."
        );
    });
}

#[test]
fn expired_sign_in() {
    crate::test_support::isolated_env_test!();
    failed_start(CLAUDE, Some(ProviderAccountAuthState::Expired), |got| {
        assert_eq!(
            got,
            "Its account Private needs sign-in. Sign in to it or choose another account for the call agent in Phone settings."
        );
    });
}

#[test]
fn exhausted_allowance() {
    crate::test_support::isolated_env_test!();
    // Claude also draws credits, so only Codex is blocked by the one exhausted allowance the fixture sets.
    failed_start(
        ("codex", "gpt-6.1-sol"),
        Some(ProviderAccountAuthState::Authenticated),
        |got| {
            assert!(
                got.starts_with("Its account Private reached its usage limit until ")
                    && got.ends_with(
                        ". Choose another account for the call agent in Phone settings."
                    )
                    && !got.contains("UTC"),
                "unexpected refusal reason: {got}"
            );
        },
    );
}

#[test]
fn repeated_discovery_failure_is_not_progress() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::before_discovery();
    let runtime = rig.harness.runtime_state();
    let run = rig
        .harness
        .block_on_test_task(runtime.warm_call_agent(None))
        .unwrap()
        .unwrap();
    assert!(unavailable_reason(&rig.status()).contains("getting ready"));
    let _retry = rig
        .harness
        .block_on_test_task(runtime.warm_call_agent(Some(&run)));
    assert_eq!(
        unavailable_reason(&rig.status()),
        "The call agent couldn’t connect to Phone. Try setting it up again."
    );
}

#[test]
fn a_start_that_works_after_a_failure_clears_the_cause() {
    use crate::calls::CallAgentStartBlock::AccountUnverified;
    crate::test_support::isolated_env_test!();
    let rig = Rig::before_discovery();
    let runtime = rig.harness.runtime_state();
    // The earlier run is gone and the account was the problem; then the account works again.
    rig.harness
        .with_app_mut(|app| app.end_agent_provider_run(&rig.session_id, &rig.agent_id))
        .unwrap();
    runtime.calls().set_start_block(Some(AccountUnverified));
    assert_eq!(
        unavailable_reason(&rig.status()),
        "The selected account hasn’t been verified. Check it in Accounts."
    );
    rig.harness
        .block_on_test_task(runtime.warm_call_agent(None))
        .unwrap();
    assert!(unavailable_reason(&rig.status()).contains("getting ready"));
}

#[test]
fn a_cause_found_for_a_replaced_call_agent_is_not_recorded() {
    use crate::calls::CallAgentStartBlock::Failed;
    crate::test_support::isolated_env_test!();
    let rig = Rig::before_discovery();
    let runtime = rig.harness.runtime_state();
    let chosen = runtime.calls().policy().call_agent;
    rig.harness
        .dispatch(LocalDaemonRequest::Call(CallRequest {
            command: policy_with(crate::calls::CallAgentChoice {
                model: "another-model".into(),
                ..stub_choice()
            }),
        }))
        .unwrap();
    // A warm that began before the change reports its failure afterwards.
    runtime.record_start_block(&chosen, Failed);
    assert_eq!(runtime.calls().start_block(), None);
}
