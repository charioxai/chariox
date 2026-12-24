//! The owner's acquisition: the owner connection and an agent acting for the owner through an access
//! grant take the path the agent's `chariox.machines.*` tools take.
use super::tool_tests::{agent_kernel, service};
use super::*;
use crate::local::{KernelConnectionClass, LocalDaemonResponse};
use crate::runtime::command::{KernelCaller, KernelCallerKind, KernelCommand, KernelCommandSource};

fn option(class_id: &str, region: &str, available: bool) -> crate::local::MachineOption {
    super::tests::option(class_id, region, available)
}

/// A acquisition request as the owner's own connection, or as a grant holder, sends it.
fn rental_command(request: &MachineAcquisitionRequest, grant: Option<&str>) -> KernelCommand {
    let caller = match grant {
        Some(grant) => KernelCaller {
            caller_id: grant.into(),
            caller_kind: KernelCallerKind::LocalClient,
            connection_class: Some(KernelConnectionClass::ExternalAgent),
            ..KernelCaller::default()
        },
        None => KernelCaller {
            caller_kind: KernelCallerKind::LocalClient,
            connection_class: Some(KernelConnectionClass::Terminal),
            ..KernelCaller::default()
        },
    };
    KernelCommand::from_local_request_with_caller(
        "acquisition",
        KernelCommandSource::LocalIpc,
        caller,
        None,
        None,
        &LocalDaemonRequest::MachineAcquisition(request.clone()),
    )
}

async fn acquisition(
    state: &KernelRuntimeState,
    request: MachineAcquisitionRequest,
    grant: Option<&str>,
) -> Result<MachineAcquisitionResult, DaemonError> {
    let command = rental_command(&request, grant);
    let router = state.job_router.as_ref().unwrap();
    match crate::runtime::control_plane::execute_acquire(
        &state.owned.config_projection.snapshot(),
        state,
        &command,
        router.kernel_gateway(),
        &request,
    )
    .await?
    {
        LocalDaemonResponse::MachineAcquisition { result } => Ok(result),
        other => panic!("unexpected response {other:?}"),
    }
}

fn rent(
    request_id: &str,
    class_id: Option<&str>,
    region: Option<&str>,
) -> MachineAcquisitionRequest {
    MachineAcquisitionRequest::Acquire {
        request_id: Some(request_id.into()),
        class_id: class_id.map(str::to_owned),
        region: region.map(str::to_owned),
        timeout_s: None,
        purpose: None,
        logins: None,
    }
}

/// An order that names the Vault login `configure_locked_vault_login` made.
fn rent_with_vault_login(
    state: &KernelRuntimeState,
    request_id: &str,
) -> MachineAcquisitionRequest {
    let profile = state
        .provider_account_profile_registry()
        .list(crate::session::DEFAULT_LOCAL_USER_ID, Some("claude"))
        .unwrap()
        .into_iter()
        .find(|profile| profile.label == "Vaulted Claude")
        .expect("the Vault login");
    rent_naming(request_id, "claude", &profile.profile_id)
}

fn rent_naming(
    request_id: &str,
    provider: &str,
    account_profile: &str,
) -> MachineAcquisitionRequest {
    let mut request = rent(request_id, Some("small"), Some("south"));
    if let MachineAcquisitionRequest::Acquire { logins, .. } = &mut request {
        *logins = Some(vec![crate::local::MachineLogin {
            provider: provider.into(),
            account_profile: account_profile.into(),
        }]);
    }
    request
}

fn allocation_ref(result: &MachineAcquisitionResult) -> String {
    match result {
        MachineAcquisitionResult::Acquired {
            allocation: crate::local::ControlPlaneResponse::Machine { allocation_ref, .. },
            ..
        }
        | MachineAcquisitionResult::Machine(crate::local::ControlPlaneResponse::Machine {
            allocation_ref,
            ..
        }) => allocation_ref.clone(),
        other => panic!("no allocation in {other:?}"),
    }
}

#[tokio::test]
async fn the_owner_lists_options_rents_reads_and_releases_one_machine() {
    let service = service(
        vec![
            option("big", "north", false),
            option("small", "south", true),
        ],
        &[],
    )
    .await;
    let (state, _token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let MachineAcquisitionResult::Options { options, .. } = acquisition(
        &state,
        MachineAcquisitionRequest::Options {
            query: None,
            region: None,
            architecture: None,
            min_vcpu: None,
            min_ram_gb: None,
            max_rate_per_minute_micros: None,
        },
        None,
    )
    .await
    .unwrap() else {
        panic!("options expected")
    };
    assert_eq!(options.len(), 2);
    let rented = acquisition(&state, rent("r1", Some("small"), Some("south")), None)
        .await
        .unwrap();
    let reference = allocation_ref(&rented);
    // A retry with the same request id returns the machine the first try got.
    let again = acquisition(&state, rent("r1", Some("small"), Some("south")), None)
        .await
        .unwrap();
    assert_eq!(allocation_ref(&again), reference);
    let status = acquisition(
        &state,
        MachineAcquisitionRequest::Status {
            allocation_ref: Some(reference.clone()),
            request_id: None,
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(allocation_ref(&status), reference);
    let released = acquisition(
        &state,
        MachineAcquisitionRequest::Release {
            allocation_ref: reference.clone(),
        },
        None,
    )
    .await
    .unwrap();
    assert!(matches!(
        released,
        MachineAcquisitionResult::Machine(crate::local::ControlPlaneResponse::Machine { ref state, .. }) if state == "deleted"
    ));
}

// Row 981: the owner names the machine like an agent does; nothing is picked.
#[tokio::test]
async fn the_owner_without_a_class_is_asked_to_name_the_machine_like_the_agent() {
    let service = service(
        vec![
            option("big", "north", false),
            option("small", "south", true),
        ],
        &[],
    )
    .await;
    let (state, _token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let error = acquisition(&state, rent("r1", None, None), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("class_id"), "{error}");
    assert!(service.acquires.lock().unwrap().is_empty());
    let rented = acquisition(&state, rent("r1", Some("small"), Some("south")), None)
        .await
        .unwrap();
    let MachineAcquisitionResult::Acquired {
        chosen: MachineAcquisitionChoice::Option {
            option: Some(option),
        },
        ..
    } = rented
    else {
        panic!("rented option expected")
    };
    assert_eq!(option.class_id, "small");
}

#[tokio::test]
async fn the_owner_is_told_plainly_when_an_option_is_out_of_stock() {
    let service = service(
        vec![option("big", "north", true), option("small", "south", true)],
        &["big"],
    )
    .await;
    let (state, _token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let error = acquisition(&state, rent("r1", Some("big"), Some("north")), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("big in north is out of stock"), "{error}");
    assert!(error.contains("In stock now: small in south."), "{error}");
}

#[tokio::test]
async fn an_agent_with_a_grant_and_no_room_raises_the_owners_card_and_rents_after_approval() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    // The owner asks to approve agent acquisitions.
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = Some(false);
    state.owned.config_projection.update(config);
    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let grant = state.insert_access_grant_for_test(runs[0].session_id());
    let asking = state.clone();
    let rented = tokio::spawn(async move {
        acquisition(
            &asking,
            rent("r1", Some("small"), Some("south")),
            Some(&grant),
        )
        .await
    });
    let card = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(card) = state
                .owned
                .user_domain_interactions(&state.kernel_owner_user_id())
                .into_iter()
                .find(|card| card.id().starts_with("machine-acquisition-"))
            {
                break card;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the owner's card");
    // Nothing was asked of the service before the owner decided.
    assert!(service.acquires.lock().unwrap().is_empty());
    state
        .with_interaction_answerer(&KernelCaller {
            caller_kind: KernelCallerKind::LocalClient,
            connection_class: Some(KernelConnectionClass::Terminal),
            ..KernelCaller::default()
        })
        .answer_terminal_runtime_interaction(
            "",
            card.id(),
            "approve",
            None,
            Some(&state.kernel_owner_user_id()),
            None,
            None,
            Some(KernelConnectionClass::Terminal),
        )
        .await
        .unwrap();
    let rented = rented.await.unwrap().unwrap();
    assert_eq!(allocation_ref(&rented), "allocation-1");
    assert_eq!(service.acquires.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_owner_connection_needs_no_card_even_when_agent_rentals_ask() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, _token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = Some(false);
    state.owned.config_projection.update(config);
    let rented = acquisition(&state, rent("r1", Some("small"), Some("south")), None)
        .await
        .unwrap();
    assert_eq!(allocation_ref(&rented), "allocation-1");
}

#[tokio::test]
async fn an_unknown_allocation_is_refused_in_plain_words() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, _token, _workspace) = agent_kernel(service.api_url.clone()).await;
    for request in [
        MachineAcquisitionRequest::Status {
            allocation_ref: Some("unknown-machine".into()),
            request_id: None,
        },
        MachineAcquisitionRequest::Release {
            allocation_ref: "unknown-machine".into(),
        },
    ] {
        let error = acquisition(&state, request, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("No machine unknown-machine belongs to this account"),
            "{error}"
        );
        assert!(!error.contains("cloud relay request"), "{error}");
    }
}

/// Configures an encrypted locked Vault holding one authenticated managed Claude login on `state`
/// so `Acquire` triggers the real Room Vault unlock card during preflight.
fn configure_locked_vault_login(
    state: &KernelRuntimeState,
    root: &std::path::Path,
) -> (std::path::PathBuf, String) {
    const VAULT_PASS: &str = "acquire-vault-test-pass";
    let vault_path = root.join("acquire-test.vault");
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.unlock_policy =
        crate::config::CredentialVaultUnlockPolicy::Always;
    config.user_config.credential_vault.path = vault_path.display().to_string();
    state.owned.config_projection.update(config.clone());

    let registry = state.provider_account_profile_registry();
    let profile = registry
        .create_managed(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            "Vaulted Claude",
        )
        .expect("create managed profile");
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        VAULT_PASS,
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("create & unlock vault");
    crate::provider::store_provider_account_credential(
        &config,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &profile.profile_id,
        "FAKE-acquire-vault-token-0123456789",
        false,
    )
    .expect("store vault login");
    crate::test_support::authenticate_provider_account(
        registry,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &profile.profile_id,
    )
    .expect("authenticate profile");
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("lock vault");
    crate::secret::clear_vault_secret_process_cache().expect("clear secret cache");
    (vault_path, VAULT_PASS.to_string())
}

async fn wait_for_vault_unlock_card(
    state: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
) -> crate::session::RuntimeInteraction {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(card) = state
                .owned
                .session_store
                .get_session(session_id)
                .ok()
                .and_then(|s| s.active_interaction_for_agent(agent_id).cloned())
                .filter(|card| card.title() == Some("Unlock Chariox Vault"))
            {
                break card;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Room Vault unlock card")
}

#[tokio::test]
async fn grant_revoked_while_vault_preflight_waits_refuses_before_posting_and_withdraws_slot() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = Some(true);
    config.user_config.agents.offload_daily_cap_micros = Some(1_000_000_000);
    state.owned.config_projection.update(config);

    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());
    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let session_id = runs[0].session_id().to_string();
    let agent_id = runs[0].agent_instance_id().unwrap().to_string();
    let grant = state.insert_access_grant_for_test(&session_id);

    let request = rent_with_vault_login(&state, "req-revoke-during-vault");
    let mut command = rental_command(&request, Some(&grant));
    command.session_id = Some(session_id.clone());
    command.agent_id = Some(agent_id.clone());

    let asking = state.clone();
    let task = tokio::spawn(async move {
        let router = asking.job_router.as_ref().unwrap();
        crate::runtime::control_plane::execute_acquire(
            &asking.owned.config_projection.snapshot(),
            &asking,
            &command,
            router.kernel_gateway(),
            &request,
        )
        .await
    });

    let card = wait_for_vault_unlock_card(&state, &session_id, &agent_id).await;
    // Revoke the agent's access grant while the Vault unlock card is open.
    state
        .revoke_kernel_access(Some("local"), Some(&grant), &state.kernel_owner_user_id())
        .expect("revoke grant");
    // Now answer the Vault card so preflight resumes.
    state
        .resolve_terminal_runtime_interaction(
            &session_id,
            card.id(),
            "unlock_once",
            Some(&vault_pass),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .expect("unlock card resolved");

    task.await
        .unwrap()
        .expect_err("revoked grant must be refused before posting the billable Cloud acquire");
    assert!(
        service.acquires.lock().unwrap().is_empty(),
        "billable Cloud acquire must never be posted after grant revocation during Vault wait"
    );
    // The without-asking reservation must have been withdrawn so a fresh authorized request can use it.
    assert!(
        state
            .owned
            .durable_state_store
            .acquired_machines(0)
            .unwrap()
            .is_empty(),
        "unsent without-asking admission slot must be withdrawn on post-preflight authority refusal"
    );
    crate::secret::lock_chariox_encrypted_vault(&vault_path).ok();
}

#[tokio::test]
async fn dropping_acquire_future_while_vault_preflight_waits_withdraws_without_asking_slot() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = Some(true);
    config.user_config.agents.offload_daily_cap_micros = Some(1_000_000_000);
    state.owned.config_projection.update(config);

    let (vault_path, _vault_pass) = configure_locked_vault_login(&state, workspace.path());
    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let session_id = runs[0].session_id().to_string();
    let agent_id = runs[0].agent_instance_id().unwrap().to_string();
    let grant = state.insert_access_grant_for_test(&session_id);

    let request = rent_with_vault_login(&state, "req-drop-during-vault");
    let mut command = rental_command(&request, Some(&grant));
    command.session_id = Some(session_id.clone());
    command.agent_id = Some(agent_id.clone());

    let asking = state.clone();
    let task = tokio::spawn(async move {
        let router = asking.job_router.as_ref().unwrap();
        crate::runtime::control_plane::execute_acquire(
            &asking.owned.config_projection.snapshot(),
            &asking,
            &command,
            router.kernel_gateway(),
            &request,
        )
        .await
    });

    let _card = wait_for_vault_unlock_card(&state, &session_id, &agent_id).await;
    assert_eq!(
        state
            .owned
            .durable_state_store
            .acquired_machines(0)
            .unwrap()
            .len(),
        1,
        "without-asking admission holds its slot while preflight waits"
    );
    // Cancel / drop the acquire future before it posts to Cloud.
    task.abort();
    let _ = task.await;

    assert!(service.acquires.lock().unwrap().is_empty());
    assert!(
        state
            .owned
            .durable_state_store
            .acquired_machines(0)
            .unwrap()
            .is_empty(),
        "dropping the unsent acquire future must withdraw its without-asking slot via drop guard"
    );
    crate::secret::lock_chariox_encrypted_vault(&vault_path).ok();
}

#[tokio::test]
async fn accepted_acquire_replay_succeeds_even_after_vault_locks_following_lost_response() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    service
        .answers
        .lock()
        .unwrap()
        .push_back(super::tool_tests::Answer::LoseResponse);
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());
    // Unlock the Vault for the initial rental attempt so preflight passes.
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        &vault_pass,
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("unlock vault for initial attempt");

    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let session_id = runs[0].session_id().to_string();
    let grant = state.insert_access_grant_for_test(&session_id);

    // 1. First acquire reaches Cloud (which accepts & bills allocation-1) then loses the response.
    let request = rent_with_vault_login(&state, "req-lost-then-locked");
    let mut command = rental_command(&request, Some(&grant));
    command.session_id = Some(session_id.clone());
    let router = state.job_router.as_ref().unwrap();
    crate::runtime::control_plane::execute_acquire(
        &state.owned.config_projection.snapshot(),
        &state,
        &command,
        router.kernel_gateway(),
        &request,
    )
    .await
    .expect_err("lost HTTP response returns an uncertain error");
    assert_eq!(service.acquires.lock().unwrap().len(), 1);

    // 2. Owner now locks their Vault (and even signs into a non-portable situation) with no Room
    // on the retry command — the accepted request_id replay must still return allocation-1.
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("lock vault before replay");
    crate::secret::clear_vault_secret_process_cache().expect("clear cache");
    let replayed = acquisition(&state, request, Some(&grant))
        .await
        .expect("replaying an accepted request_id must not fail local portability/Vault preflight");
    assert_eq!(allocation_ref(&replayed), "allocation-1");
}

#[tokio::test]
async fn acquire_from_room_drives_vault_unlock_card_and_exports_with_room_carry_hold() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());

    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let session_id = runs[0].session_id().to_string();
    let agent_id = runs[0].agent_instance_id().unwrap().to_string();
    let grant = state.insert_access_grant_for_test(&session_id);

    let request = rent_with_vault_login(&state, "req-room-unlock-export");
    let mut command = rental_command(&request, Some(&grant));
    command.session_id = Some(session_id.clone());
    command.agent_id = Some(agent_id.clone());

    let asking = state.clone();
    let task = tokio::spawn(async move {
        let router = asking.job_router.as_ref().unwrap();
        match crate::runtime::control_plane::execute_acquire(
            &asking.owned.config_projection.snapshot(),
            &asking,
            &command,
            router.kernel_gateway(),
            &request,
        )
        .await?
        {
            LocalDaemonResponse::MachineAcquisition { result } => Ok::<_, DaemonError>(result),
            other => panic!("unexpected {other:?}"),
        }
    });

    // Wait for the real Room Vault unlock card and answer it with the passphrase.
    let card = wait_for_vault_unlock_card(&state, &session_id, &agent_id).await;
    assert!(
        service.acquires.lock().unwrap().is_empty(),
        "Cloud acquire must not be posted before the Room Vault unlock card is answered"
    );
    state
        .resolve_terminal_runtime_interaction(
            &session_id,
            card.id(),
            "unlock_once",
            Some(&vault_pass),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .expect("resolve Room unlock card");

    let acquired = task
        .await
        .unwrap()
        .expect("acquire succeeds after Room unlock");
    let alloc = allocation_ref(&acquired);
    assert_eq!(alloc, "allocation-1");

    // Verify durable install binding recorded the Room + launch_id and export consumes the Room's carry hold.
    let binding = state
        .agent_install_binding(&alloc)
        .expect("durable install binding recorded for acquired allocation");
    let expected_prefix = format!(
        "agent-acquire:{}:",
        service.acquires.lock().unwrap()[0]["request_id"]
            .as_str()
            .expect("captured acquire request_id")
    );
    assert_eq!(
        binding.context.session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert!(
        binding
            .context
            .launch_id
            .as_deref()
            .is_some_and(|id| id.starts_with(&expected_prefix) && id.len() > expected_prefix.len()),
        "binding launch_id must carry per-attempt unique suffix under {expected_prefix}, got {:?}",
        binding.context.launch_id
    );
    let guard = state
        .vault_for_login_export(
            binding.context.session_id.as_deref(),
            binding.context.launch_id.as_deref(),
        )
        .await
        .expect("export takes the carry hold unlocked by the Room interaction");
    assert!(guard.still_unlocked());
    crate::secret::lock_chariox_encrypted_vault(&vault_path).ok();
}

#[tokio::test]
async fn concurrent_without_asking_acquire_with_same_request_id_never_bypasses_locked_vault_preflight(
) {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = Some(true);
    config.user_config.agents.offload_daily_cap_micros = Some(1_000_000_000);
    state.owned.config_projection.update(config);

    let (vault_path, _vault_pass) = configure_locked_vault_login(&state, workspace.path());
    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let session_id = runs[0].session_id().to_string();
    let agent_id = runs[0].agent_instance_id().unwrap().to_string();
    let grant = state.insert_access_grant_for_test(&session_id);

    let request = rent_with_vault_login(&state, "req-concurrent-locked");
    let mut first_cmd = rental_command(&request, Some(&grant));
    first_cmd.session_id = Some(session_id.clone());
    first_cmd.agent_id = Some(agent_id.clone());

    let asking = state.clone();
    let first_req = request.clone();
    let first_task = tokio::spawn(async move {
        let router = asking.job_router.as_ref().unwrap();
        crate::runtime::control_plane::execute_acquire(
            &asking.owned.config_projection.snapshot(),
            &asking,
            &first_cmd,
            router.kernel_gateway(),
            &first_req,
        )
        .await
    });

    let _card = wait_for_vault_unlock_card(&state, &session_id, &agent_id).await;
    assert!(service.acquires.lock().unwrap().is_empty());

    // A concurrent acquire carrying the same request_id while the first attempt is still waiting on
    // Vault unlock must NOT treat the without-asking ledger hit as an accepted Cloud replay.
    let second_error = acquisition(&state, request, Some(&grant))
        .await
        .expect_err("concurrent acquire with locked Vault must fail preflight instead of posting");
    assert!(
        second_error.to_string().contains("Vault") || second_error.to_string().contains("vault"),
        "expected Vault refusal, got: {second_error}"
    );
    assert!(
        service.acquires.lock().unwrap().is_empty(),
        "concurrent without-asking retry must never post a billable Cloud acquire while Vault is locked"
    );

    first_task.abort();
    let _ = first_task.await;
    crate::secret::lock_chariox_encrypted_vault(&vault_path).ok();
}

#[tokio::test]
async fn prior_posting_lost_before_cloud_receives_it_still_runs_locked_vault_preflight() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, _vault_pass) = configure_locked_vault_login(&state, workspace.path());
    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let session_id = runs[0].session_id().to_string();
    let grant = state.insert_access_grant_for_test(&session_id);

    // Derive the exact owner-scoped Cloud request_id the kernel uses for "req-never-reached-cloud"
    // and record a durable `posting` attempt whose HTTP request never reached Cloud (`List` is empty).
    let derived_request_id = super::choice::service_request_id(
        &state.owned.config_projection.snapshot().daemon_id,
        &format!("owner:{}", state.kernel_owner_user_id()),
        "req-never-reached-cloud",
    );
    state.record_agent_acquire_posting(
        &derived_request_id,
        Some(&session_id),
        &format!("agent-acquire:{derived_request_id}"),
        Some("small"),
        Some("south"),
    );

    let request = rent_with_vault_login(&state, "req-never-reached-cloud");
    acquisition(&state, request, Some(&grant)).await.expect_err(
        "a posting attempt absent from Cloud inventory must still pass Vault preflight",
    );
    assert!(
        service.acquires.lock().unwrap().is_empty(),
        "must not post a create-capable Cloud acquire when Cloud has no accepted allocation and Vault is locked"
    );
    crate::secret::lock_chariox_encrypted_vault(&vault_path).ok();
}

#[tokio::test]
async fn inventory_discovery_after_lost_response_and_restart_recovers_original_room_and_launch_id()
{
    let service = service(vec![option("small", "south", true)], &[]).await;
    service
        .answers
        .lock()
        .unwrap()
        .push_back(super::tool_tests::Answer::LoseResponse);
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        &vault_pass,
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("unlock vault for initial attempt");

    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let session_id = runs[0].session_id().to_string();
    let grant = state.insert_access_grant_for_test(&session_id);

    let request = rent_with_vault_login(&state, "req-lost-room-recovery");
    let mut command = rental_command(&request, Some(&grant));
    command.session_id = Some(session_id.clone());
    let router = state.job_router.as_ref().unwrap();
    crate::runtime::control_plane::execute_acquire(
        &state.owned.config_projection.snapshot(),
        &state,
        &command,
        router.kernel_gateway(),
        &request,
    )
    .await
    .expect_err("lost HTTP response returns an error after Cloud commits allocation-1");
    let derived_request_id = service.acquires.lock().unwrap()[0]["request_id"]
        .as_str()
        .expect("derived request_id")
        .to_string();
    let original_launch_id = state
        .prior_agent_acquire_attempt(&derived_request_id)
        .expect("durable acquire attempt recorded before posting")
        .launch_id;
    let expected_prefix = format!("agent-acquire:{derived_request_id}:");
    assert!(
        original_launch_id.starts_with(&expected_prefix)
            && original_launch_id.len() > expected_prefix.len(),
        "durable posting must record a per-attempt launch_id with a non-empty suffix after {expected_prefix}, got {original_launch_id}"
    );
    assert!(
        state.agent_install_binding("allocation-1").is_none(),
        "allocation_ref was never received before the simulated restart"
    );

    // Lock the Vault and discover the allocation first via read-only `List {}` (carrying `request_id`)
    // AND via read-only `Status` (`Get`), before any Acquire replay.
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("lock vault");
    crate::secret::clear_vault_secret_process_cache().expect("clear cache");
    let list_req = crate::local::ControlPlaneRequest::List {};
    let list_cmd = KernelCommand::from_local_request_with_caller(
        "list",
        KernelCommandSource::LocalIpc,
        KernelCaller {
            caller_id: grant.clone(),
            caller_kind: KernelCallerKind::LocalClient,
            connection_class: Some(KernelConnectionClass::ExternalAgent),
            ..KernelCaller::default()
        },
        None,
        None,
        &LocalDaemonRequest::ControlPlane(list_req.clone()),
    );
    let listed = crate::runtime::control_plane::execute(
        &state.owned.config_projection.snapshot(),
        &state,
        &list_cmd,
        router.kernel_gateway(),
        &list_req,
    )
    .await
    .expect("read-only List discovery succeeds when Cloud includes request_id");
    assert!(
        !serde_json::to_string(&listed)
            .expect("serialize LocalDaemonResponse")
            .contains(&derived_request_id),
        "internal Cloud request_id must be stripped before LocalDaemonResponse"
    );
    let list_binding = state.agent_install_binding("allocation-1").expect(
        "List discovery must recover the acquiring Room and launch_id from durable acquire history",
    );
    assert_eq!(
        list_binding.context.session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert_eq!(
        list_binding.context.launch_id.as_deref(),
        Some(original_launch_id.as_str()),
        "List discovery must recover the exact original preflight launch_id"
    );

    // Clear the binding again and verify read-only Status (`Get`) also recovers the exact Room + launch_id.
    state.forget_agent_install("allocation-1");
    assert!(state.agent_install_binding("allocation-1").is_none());
    let status = acquisition(
        &state,
        MachineAcquisitionRequest::Status {
            allocation_ref: Some("allocation-1".into()),
            request_id: None,
        },
        Some(&grant),
    )
    .await
    .expect("read-only status discovery succeeds with locked Vault");
    assert_eq!(allocation_ref(&status), "allocation-1");

    let binding = state.agent_install_binding("allocation-1").expect(
        "Get discovery must recover the acquiring Room and launch_id from durable acquire history",
    );
    assert_eq!(
        binding.context.session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert_eq!(
        binding.context.launch_id.as_deref(),
        Some(original_launch_id.as_str()),
        "Get discovery must recover the exact original preflight launch_id"
    );
}

#[tokio::test]
async fn acquire_replay_from_different_room_preserves_original_acquiring_room() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        &vault_pass,
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("unlock vault");

    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let room_1 = runs[0].session_id().to_string();
    let grant = state.insert_access_grant_for_test(&room_1);
    let (session_2, _agent_2) = state
        .with_app_side_effect({
            let req = workspace.session_request();
            move |app| crate::app::KernelSessionService::new(app).create_session(req)
        })
        .await
        .expect("create second room");
    let room_2 = session_2.id().to_string();
    assert_ne!(room_1, room_2);

    let request = rent_with_vault_login(&state, "req-preserve-room");
    let mut cmd_room_1 = rental_command(&request, Some(&grant));
    cmd_room_1.session_id = Some(room_1.clone());
    let router = state.job_router.as_ref().unwrap();
    let LocalDaemonResponse::MachineAcquisition { result: first } =
        crate::runtime::control_plane::execute_acquire(
            &state.owned.config_projection.snapshot(),
            &state,
            &cmd_room_1,
            router.kernel_gateway(),
            &request,
        )
        .await
        .expect("initial acquire in room 1")
    else {
        panic!("expected machine acquisition");
    };
    assert_eq!(allocation_ref(&first), "allocation-1");

    // Lock Vault and replay the accepted request_id from a different real Room.
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("lock vault");
    crate::secret::clear_vault_secret_process_cache().expect("clear cache");
    let mut cmd_room_2 = rental_command(&request, Some(&grant));
    cmd_room_2.session_id = Some(room_2);
    let LocalDaemonResponse::MachineAcquisition { result: second } =
        crate::runtime::control_plane::execute_acquire(
            &state.owned.config_projection.snapshot(),
            &state,
            &cmd_room_2,
            router.kernel_gateway(),
            &request,
        )
        .await
        .expect("accepted replay from another room succeeds with locked Vault")
    else {
        panic!("expected machine acquisition");
    };
    assert_eq!(allocation_ref(&second), "allocation-1");

    let binding = state
        .agent_install_binding("allocation-1")
        .expect("install binding retained");
    assert_eq!(
        binding.context.session_id.as_deref(),
        Some(room_1.as_str()),
        "replay from another Room must not overwrite the original acquiring Room"
    );
}

#[tokio::test]
async fn racing_retry_from_other_room_with_empty_inventory_preserves_first_posting_room() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        &vault_pass,
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("unlock vault");

    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let room_1 = runs[0].session_id().to_string();
    let grant = state.insert_access_grant_for_test(&room_1);
    let (session_2, _agent_2) = state
        .with_app_side_effect({
            let req = workspace.session_request();
            move |app| crate::app::KernelSessionService::new(app).create_session(req)
        })
        .await
        .expect("create second room");
    let room_2 = session_2.id().to_string();
    assert_ne!(room_1, room_2);

    let request = rent_with_vault_login(&state, "req-racing-retry");
    let derived_request_id = super::choice::service_request_id(
        &state.owned.config_projection.snapshot().daemon_id,
        &format!("owner:{}", state.kernel_owner_user_id()),
        "req-racing-retry",
    );
    let room_1_launch_id = format!("agent-acquire:{derived_request_id}");

    // Room A records its initial posting before Cloud has committed the allocation (so Cloud's
    // `List` inventory is still empty when Room B races in with the same request_id).
    assert!(
        state.record_agent_acquire_posting(
            &derived_request_id,
            Some(&room_1),
            &room_1_launch_id,
            Some("small"),
            Some("south"),
        ),
        "first dispatch claims the durable posting record"
    );

    // Room B retries the same request_id while Cloud inventory is still empty. Room B enters
    // preflight and calls `record_agent_acquire_posting`, which must preserve Room A's record.
    let mut cmd_room_2 = rental_command(&request, Some(&grant));
    cmd_room_2.session_id = Some(room_2.clone());
    let router = state.job_router.as_ref().unwrap();
    let LocalDaemonResponse::MachineAcquisition { result: replayed } =
        crate::runtime::control_plane::execute_acquire(
            &state.owned.config_projection.snapshot(),
            &state,
            &cmd_room_2,
            router.kernel_gateway(),
            &request,
        )
        .await
        .expect("racing retry completes against Cloud")
    else {
        panic!("expected machine acquisition");
    };
    assert_eq!(allocation_ref(&replayed), "allocation-1");

    let prior = state
        .prior_agent_acquire_attempt(&derived_request_id)
        .expect("durable acquire attempt retained");
    assert_eq!(
        prior.session_id.as_deref(),
        Some(room_1.as_str()),
        "racing retry after empty inventory must preserve the first dispatch's Room"
    );
    assert_eq!(
        prior.launch_id, room_1_launch_id,
        "racing retry after empty inventory must preserve the first dispatch's launch_id"
    );

    let binding = state
        .agent_install_binding("allocation-1")
        .expect("allocation bound to original acquiring Room");
    assert_eq!(binding.context.session_id.as_deref(), Some(room_1.as_str()));
    assert_eq!(
        binding.context.launch_id.as_deref(),
        Some(room_1_launch_id.as_str())
    );

    // Simulate a lost reply / fresh Get discovery with a locked Vault: discovery must still bind
    // the allocation to Room A (never Room B).
    state.forget_agent_install("allocation-1");
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("lock vault");
    crate::secret::clear_vault_secret_process_cache().expect("clear cache");
    let status = acquisition(
        &state,
        MachineAcquisitionRequest::Status {
            allocation_ref: Some("allocation-1".into()),
            request_id: None,
        },
        Some(&grant),
    )
    .await
    .expect("read-only Get discovery succeeds");
    assert_eq!(allocation_ref(&status), "allocation-1");
    let recovered = state
        .agent_install_binding("allocation-1")
        .expect("Get discovery recovers Room A binding");
    assert_eq!(
        recovered.context.session_id.as_deref(),
        Some(room_1.as_str())
    );
    assert_eq!(
        recovered.context.launch_id.as_deref(),
        Some(room_1_launch_id.as_str())
    );
}

#[tokio::test]
async fn concurrent_preflights_from_two_rooms_use_distinct_launch_ids_so_export_asks_posting_owner_room(
) {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());

    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let room_1 = runs[0].session_id().to_string();
    let agent_1 = runs[0].agent_instance_id().unwrap().to_string();
    let (session_2, agent_2_rec) = state
        .with_app_side_effect({
            let req = workspace.session_request();
            move |app| crate::app::KernelSessionService::new(app).create_session(req)
        })
        .await
        .expect("create second room");
    let room_2 = session_2.id().to_string();
    let agent_2 = agent_2_rec.id().to_string();
    assert_ne!(room_1, room_2);
    let grant_1 = state.insert_access_grant_for_test(&room_1);
    let grant_2 = state.insert_access_grant_for_test(&room_2);

    let request = rent_with_vault_login(&state, "req-concurrent-preflight");
    let mut cmd_1 = rental_command(&request, Some(&grant_1));
    cmd_1.session_id = Some(room_1.clone());
    cmd_1.agent_id = Some(agent_1.clone());
    let mut cmd_2 = rental_command(&request, Some(&grant_2));
    cmd_2.session_id = Some(room_2.clone());
    cmd_2.agent_id = Some(agent_2.clone());

    // Both Rooms enter preflight while no posting exists yet; each must receive its own distinct launch_id.
    let state_1 = state.clone();
    let req_1 = request.clone();
    let task_1 = tokio::spawn(async move {
        let router = state_1.job_router.as_ref().unwrap();
        crate::runtime::control_plane::execute_acquire(
            &state_1.owned.config_projection.snapshot(),
            &state_1,
            &cmd_1,
            router.kernel_gateway(),
            &req_1,
        )
        .await
    });
    let card_1 = wait_for_vault_unlock_card(&state, &room_1, &agent_1).await;

    let state_2 = state.clone();
    let req_2 = request.clone();
    let task_2 = tokio::spawn(async move {
        let router = state_2.job_router.as_ref().unwrap();
        crate::runtime::control_plane::execute_acquire(
            &state_2.owned.config_projection.snapshot(),
            &state_2,
            &cmd_2,
            router.kernel_gateway(),
            &req_2,
        )
        .await
    });
    let card_2 = wait_for_vault_unlock_card(&state, &room_2, &agent_2).await;

    // Room 1 unlocks and posts first, owning the durable posting record and allocation binding.
    state
        .resolve_terminal_runtime_interaction(
            &room_1,
            card_1.id(),
            "unlock_once",
            Some(&vault_pass),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .expect("resolve Room 1 unlock card");
    let _ = task_1.await.unwrap().expect("Room 1 acquire succeeds");

    // Room 2 finishes preflight AFTER Room 1 posted; because its launch_id is distinct, it must
    // NOT replace Room 1's stored Vault carry-hold command.
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("lock vault before Room 2");
    state
        .resolve_terminal_runtime_interaction(
            &room_2,
            card_2.id(),
            "unlock_once",
            Some(&vault_pass),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .expect("resolve Room 2 unlock card");
    let _ = task_2.await.unwrap().expect("Room 2 replay succeeds");

    let binding = state
        .agent_install_binding("allocation-1")
        .expect("allocation bound to Room 1");
    assert_eq!(binding.context.session_id.as_deref(), Some(room_1.as_str()));

    // Lock the Vault so the export's next unlock must re-prompt via the stored carry-hold command;
    // it MUST prompt Room 1 (the posting owner), never Room 2.
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("lock vault before export");
    let export_state = state.clone();
    let export_session = binding.context.session_id.clone();
    let export_launch = binding.context.launch_id.clone();
    let export_task = tokio::spawn(async move {
        export_state
            .vault_for_login_export(export_session.as_deref(), export_launch.as_deref())
            .await
    });

    let export_card = wait_for_vault_unlock_card(&state, &room_1, &agent_1).await;
    assert!(
        state
            .owned
            .session_store
            .get_session(&room_2)
            .unwrap()
            .active_interaction_for_agent(&agent_2)
            .is_none(),
        "export unlock must go to Room 1, never to Room 2"
    );
    state
        .resolve_terminal_runtime_interaction(
            &room_1,
            export_card.id(),
            "unlock_once",
            Some(&vault_pass),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .expect("resolve Room 1 export unlock card");
    let guard = export_task
        .await
        .unwrap()
        .expect("export acquires Vault unlock from Room 1");
    assert!(guard.still_unlocked());

    // Expiring Room 2's superseded preflight carry-hold while Room 1's newer export unlock is in
    // use must NEVER lock the Vault out from under Room 1's active export guard.
    assert!(
        state.expire_vault_carry_holds_for_test() >= 1,
        "Room 2's superseded carry-hold was still armed before expiration"
    );
    assert!(
        guard.still_unlocked(),
        "expiring a superseded preflight hold must not close Room 1's newer Vault unlock"
    );
    assert!(
        crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault status")
            .unlocked,
        "Vault remains unlocked for the active export after superseded hold drops"
    );
    drop(guard);
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault status after export guard drop")
            .unlocked,
        "dropping Room 1's own single-use export guard locks the Vault cleanly"
    );
    crate::secret::lock_chariox_encrypted_vault(&vault_path).ok();
}

#[test]
fn single_use_guard_captures_generation_atomically_across_unlock_replacement() {
    let dir = std::env::temp_dir().join(format!(
        "chariox-vault-guard-gen-race-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let vault_path = dir.join("vault.json");
    let passphrase = "guard-generation-race-passphrase";
    crate::secret::create_chariox_encrypted_vault_for_test(&vault_path, passphrase)
        .expect("create vault");

    // 1. Unlock once and atomically claim its single-use generation.
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        passphrase,
        crate::secret::VaultUnlockLease::SingleUse,
    )
    .expect("unlock generation 1");
    let claimed_gen_1 = crate::secret::take_chariox_vault_single_use_unlock(&vault_path, "op-1")
        .expect("claim single-use unlock")
        .expect("single-use unlock yields its generation atomically");

    // 2. Simulate the Vault locking and reopening with a newer generation BEFORE guard construction.
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("lock generation 1");
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        passphrase,
        crate::secret::VaultUnlockLease::SingleUse,
    )
    .expect("unlock generation 2");
    let current_gen_2 = crate::secret::current_chariox_encrypted_vault_generation(&vault_path)
        .expect("generation 2 active");
    assert_ne!(claimed_gen_1, current_gen_2);

    // 3. Guard constructed from the atomically claimed generation 1 sees it was superseded and
    // dropping it MUST NOT close generation 2.
    let stale_guard = crate::runtime::state::VaultUnlockGuard::unlocked_for_operation(
        vault_path.clone(),
        claimed_gen_1,
    );
    assert!(
        !stale_guard.still_unlocked(),
        "guard bound to generation 1 must not treat generation 2 as its own unlock"
    );
    drop(stale_guard);
    assert!(
        crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault status after stale guard drop")
            .unlocked,
        "dropping a guard for generation 1 must leave generation 2 unlocked"
    );
    assert_eq!(
        crate::secret::current_chariox_encrypted_vault_generation(&vault_path),
        Some(current_gen_2)
    );

    crate::secret::lock_chariox_encrypted_vault(&vault_path).ok();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn timed_carry_hold_revalidates_and_claims_replacement_single_use_unlock_on_export() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());

    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let room_id = runs[0].session_id().to_string();
    let agent_id = runs[0].agent_instance_id().unwrap().to_string();
    let grant = state.insert_access_grant_for_test(&room_id);

    // 1. Open the Vault with a timed lease and run acquire preflight so it stores a non-relocking
    // carry-hold tied to that timed unlock generation.
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        &vault_pass,
        crate::secret::VaultUnlockLease::TtlMinutes(30),
    )
    .expect("timed unlock before preflight");

    let request = rent_with_vault_login(&state, "req-timed-then-single");
    let mut cmd = rental_command(&request, Some(&grant));
    cmd.session_id = Some(room_id.clone());
    cmd.agent_id = Some(agent_id);
    let router = state.job_router.as_ref().unwrap();
    let _ = crate::runtime::control_plane::execute_acquire(
        &state.owned.config_projection.snapshot(),
        &state,
        &cmd,
        router.kernel_gateway(),
        &request,
    )
    .await
    .expect("acquire with timed Vault unlock succeeds");

    let binding = state
        .agent_install_binding("allocation-1")
        .expect("allocation bound");

    // 2. Before export runs, the owner locks the Vault and reopens it with "ask every time"
    // (SingleUse). The stale timed carry-hold must NOT bypass the single-use claim.
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("owner locks timed Vault");
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        &vault_pass,
        crate::secret::VaultUnlockLease::SingleUse,
    )
    .expect("owner reopens with single-use");
    assert!(crate::secret::chariox_vault_single_use_unlocked(&vault_path).unwrap());

    // 3. Export runs: the stale timed carry-hold fails generation revalidation, re-enters normal
    // acquisition, and claims the replacement SingleUse unlock.
    let export_guard = state
        .vault_for_login_export(
            binding.context.session_id.as_deref(),
            binding.context.launch_id.as_deref(),
        )
        .await
        .expect("export claims replacement single-use unlock");
    assert!(
        export_guard.locks_on_drop(),
        "export must claim the replacement single-use unlock instead of reusing the stale timed hold"
    );
    assert!(
        !crate::secret::chariox_vault_single_use_unlocked(&vault_path).unwrap(),
        "single-use unlock must be consumed by export rather than left available to later operations"
    );

    // 4. Dropping the export guard relocks the Vault cleanly.
    drop(export_guard);
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault status after export drop")
            .unlocked,
        "dropping the export guard locks the claimed single-use Vault"
    );
}

#[tokio::test]
async fn timed_carry_hold_routes_to_room_wait_when_replacement_single_use_is_held_for_another() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());

    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let room_id = runs[0].session_id().to_string();
    let agent_id = runs[0].agent_instance_id().unwrap().to_string();
    let grant = state.insert_access_grant_for_test(&room_id);

    // 1. Open Vault with a timed lease and run acquire preflight so it stores a timed carry-hold.
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        &vault_pass,
        crate::secret::VaultUnlockLease::TtlMinutes(30),
    )
    .expect("timed unlock before preflight");

    let request = rent_with_vault_login(&state, "req-timed-held-other");
    let mut cmd = rental_command(&request, Some(&grant));
    cmd.session_id = Some(room_id.clone());
    cmd.agent_id = Some(agent_id.clone());
    let router = state.job_router.as_ref().unwrap();
    let _ = crate::runtime::control_plane::execute_acquire(
        &state.owned.config_projection.snapshot(),
        &state,
        &cmd,
        router.kernel_gateway(),
        &request,
    )
    .await
    .expect("acquire with timed Vault unlock succeeds");

    let binding = state
        .agent_install_binding("allocation-1")
        .expect("allocation bound");

    // 2. Owner locks Vault, reopens with SingleUse, and ANOTHER agent claims that SingleUse unlock
    // before export runs.
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("lock timed Vault");
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        &vault_pass,
        crate::secret::VaultUnlockLease::SingleUse,
    )
    .expect("reopen with single-use");
    let other_agent_guard = crate::runtime::state::VaultUnlockGuard::for_existing_unlock(
        vault_path.clone(),
        "other-agent",
    )
    .expect("other agent claims replacement single-use unlock")
    .expect("other agent guard");
    assert!(other_agent_guard.locks_on_drop());

    // 3. Export runs: stale timed carry-hold fails generation validation, atomic claim sees
    // HeldForAnother, so export MUST NOT piggyback on other_agent_guard — it routes to the Room
    // unlock card instead.
    let export_state = state.clone();
    let export_session = binding.context.session_id.clone();
    let export_launch = binding.context.launch_id.clone();
    let export_task = tokio::spawn(async move {
        export_state
            .vault_for_login_export(export_session.as_deref(), export_launch.as_deref())
            .await
    });

    let export_card = wait_for_vault_unlock_card(&state, &room_id, &agent_id).await;

    // 4. Other agent finishes and drops its guard (locking the Vault) while export is waiting for
    // its own card; resolving the card gives export its own relocking guard cleanly.
    drop(other_agent_guard);
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault locked when other agent finished")
            .unlocked
    );
    state
        .resolve_terminal_runtime_interaction(
            &room_id,
            export_card.id(),
            "unlock_once",
            Some(&vault_pass),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .expect("resolve export unlock card");
    let export_guard = export_task
        .await
        .unwrap()
        .expect("export receives its own Vault unlock guard");
    assert!(export_guard.still_unlocked());
    assert!(export_guard.locks_on_drop());
    drop(export_guard);
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault locked after export guard drop")
            .unlocked
    );
}

#[tokio::test]
async fn overlapping_same_agent_exports_keep_distinct_claims_and_do_not_relock_active_reader() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());
    let config = state.owned.config_projection.snapshot();
    let profile_id = state
        .provider_account_profile_registry()
        .list(crate::session::DEFAULT_LOCAL_USER_ID, Some("claude"))
        .expect("list owner claude profiles")
        .into_iter()
        .next()
        .expect("vaulted claude profile")
        .profile_id;

    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let room_id = runs[0].session_id().to_string();
    let agent_id = runs[0].agent_instance_id().unwrap().to_string();
    let grant = state.insert_access_grant_for_test(&room_id);
    let router = state.job_router.as_ref().unwrap();

    // 1. Launch 1 acquires with a single-use unlock, then Launch 2 from the SAME agent preflights
    // while Launch 1's carry hold keeps the Vault open.
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        &vault_pass,
        crate::secret::VaultUnlockLease::SingleUse,
    )
    .expect("single-use unlock for launch 1");

    let req1 = rent_with_vault_login(&state, "req-overlap-same-agent-1");
    let mut cmd1 = rental_command(&req1, Some(&grant));
    cmd1.session_id = Some(room_id.clone());
    cmd1.agent_id = Some(agent_id.clone());
    let crate::local::LocalDaemonResponse::MachineAcquisition { result: rented1 } =
        crate::runtime::control_plane::execute_acquire(
            &config,
            &state,
            &cmd1,
            router.kernel_gateway(),
            &req1,
        )
        .await
        .expect("launch 1 acquire succeeds")
    else {
        panic!("expected MachineAcquisition response for launch 1");
    };
    let alloc1 = allocation_ref(&rented1);
    let binding1 = state
        .agent_install_binding(&alloc1)
        .expect("launch 1 bound");

    let req2 = rent_with_vault_login(&state, "req-overlap-same-agent-2");
    let mut cmd2 = rental_command(&req2, Some(&grant));
    cmd2.session_id = Some(room_id.clone());
    cmd2.agent_id = Some(agent_id.clone());
    let crate::local::LocalDaemonResponse::MachineAcquisition { result: rented2 } =
        crate::runtime::control_plane::execute_acquire(
            &config,
            &state,
            &cmd2,
            router.kernel_gateway(),
            &req2,
        )
        .await
        .expect("launch 2 preflight passes while launch 1 holds Vault open")
    else {
        panic!("expected MachineAcquisition response for launch 2");
    };
    let alloc2 = allocation_ref(&rented2);
    let binding2 = state
        .agent_install_binding(&alloc2)
        .expect("launch 2 bound");
    assert_ne!(binding1.context.launch_id, binding2.context.launch_id);

    // 2. Export 1 starts and takes its single-use guard, staying active (credentials not read yet).
    let guard1 = state
        .vault_for_login_export(
            binding1.context.session_id.as_deref(),
            binding1.context.launch_id.as_deref(),
        )
        .await
        .expect("export 1 takes launch 1's single-use hold");
    assert!(guard1.locks_on_drop());

    // 3. Export 2 from the SAME agent starts while Export 1 is still active: must NOT borrow
    // Export 1's claim; must request its own Room unlock card.
    let state2 = state.clone();
    let session2 = binding2.context.session_id.clone();
    let launch2 = binding2.context.launch_id.clone();
    let export2_task = tokio::spawn(async move {
        state2
            .vault_for_login_export(session2.as_deref(), launch2.as_deref())
            .await
    });
    let card2 = wait_for_vault_unlock_card(&state, &room_id, &agent_id).await;

    // 4. Owner answers Export 2's card with "unlock_once" WHILE Export 1 is still active.
    state
        .resolve_terminal_runtime_interaction(
            &room_id,
            card2.id(),
            "unlock_once",
            Some(&vault_pass),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .expect("resolve export 2 unlock card while export 1 is active");
    let guard2 = export2_task
        .await
        .unwrap()
        .expect("export 2 receives its own single-use guard");
    assert!(guard2.locks_on_drop());

    // 5. Export 2 reads credentials and finishes FIRST, dropping guard2 BEFORE Export 1 reads.
    assert!(
        crate::provider::resolve_provider_account_credentials(
            &config,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile_id,
        )
        .is_ok(),
        "export 2 reads credentials cleanly"
    );
    drop(guard2);

    // 6. Export 1 is still active: Vault MUST stay open so Export 1 finishes reading cleanly.
    assert!(
        crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault status while export 1 still active")
            .unlocked,
        "export 2 finishing first must not relock the Vault while export 1 still holds its claim"
    );
    assert!(
        crate::provider::resolve_provider_account_credentials(
            &config,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile_id,
        )
        .is_ok(),
        "export 1 reads its credentials after export 2 finishes and drops its guard"
    );

    // 7. Once Export 1 also finishes, all single-use claims are gone and the Vault relocks.
    drop(guard1);
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault locked once all overlapping single-use claims finish")
            .unlocked
    );
}

#[tokio::test]
async fn preflight_single_use_carry_hold_is_honored_after_second_export_finishes_first() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());
    let config = state.owned.config_projection.snapshot();
    let profile_id = state
        .provider_account_profile_registry()
        .list(crate::session::DEFAULT_LOCAL_USER_ID, Some("claude"))
        .expect("list owner claude profiles")
        .into_iter()
        .next()
        .expect("vaulted claude profile")
        .profile_id;

    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let room_id = runs[0].session_id().to_string();
    let agent_id = runs[0].agent_instance_id().unwrap().to_string();
    let grant = state.insert_access_grant_for_test(&room_id);
    let router = state.job_router.as_ref().unwrap();

    // 1. Launch A acquires with a single-use unlock (stored as a live carry hold), and Launch B
    // from the same agent preflights while Launch A's carry hold keeps the Vault open.
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        &vault_pass,
        crate::secret::VaultUnlockLease::SingleUse,
    )
    .expect("single-use unlock for launch A");

    let req_a = rent_with_vault_login(&state, "req-carry-honor-a");
    let mut cmd_a = rental_command(&req_a, Some(&grant));
    cmd_a.session_id = Some(room_id.clone());
    cmd_a.agent_id = Some(agent_id.clone());
    let crate::local::LocalDaemonResponse::MachineAcquisition { result: rented_a } =
        crate::runtime::control_plane::execute_acquire(
            &config,
            &state,
            &cmd_a,
            router.kernel_gateway(),
            &req_a,
        )
        .await
        .expect("launch A acquire succeeds")
    else {
        panic!("expected MachineAcquisition response for launch A");
    };
    let alloc_a = allocation_ref(&rented_a);
    let binding_a = state
        .agent_install_binding(&alloc_a)
        .expect("launch A bound");

    let req_b = rent_with_vault_login(&state, "req-carry-honor-b");
    let mut cmd_b = rental_command(&req_b, Some(&grant));
    cmd_b.session_id = Some(room_id.clone());
    cmd_b.agent_id = Some(agent_id.clone());
    let crate::local::LocalDaemonResponse::MachineAcquisition { result: rented_b } =
        crate::runtime::control_plane::execute_acquire(
            &config,
            &state,
            &cmd_b,
            router.kernel_gateway(),
            &req_b,
        )
        .await
        .expect("launch B preflight passes while launch A holds Vault open")
    else {
        panic!("expected MachineAcquisition response for launch B");
    };
    let alloc_b = allocation_ref(&rented_b);
    let binding_b = state
        .agent_install_binding(&alloc_b)
        .expect("launch B bound");

    // 2. Launch B reaches export FIRST while Launch A is still waiting on its preflight carry hold:
    // Launch B asks for its own unlock, reads credentials, and drops its guard.
    let state_b = state.clone();
    let session_b = binding_b.context.session_id.clone();
    let launch_b = binding_b.context.launch_id.clone();
    let export_b_task = tokio::spawn(async move {
        state_b
            .vault_for_login_export(session_b.as_deref(), launch_b.as_deref())
            .await
    });
    let card_b = wait_for_vault_unlock_card(&state, &room_id, &agent_id).await;
    state
        .resolve_terminal_runtime_interaction(
            &room_id,
            card_b.id(),
            "unlock_once",
            Some(&vault_pass),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .expect("resolve launch B unlock card while launch A carry hold is live");
    let guard_b = export_b_task
        .await
        .unwrap()
        .expect("launch B receives its own single-use guard");
    assert!(guard_b.locks_on_drop());
    assert!(crate::provider::resolve_provider_account_credentials(
        &config,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &profile_id,
    )
    .is_ok());
    drop(guard_b);

    // 3. Vault stays open for Launch A's live preflight carry hold; when Launch A reaches export
    // AFTER Launch B finished, it uses its held unlock immediately with NO second Room unlock card.
    assert!(
        crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault stays open for launch A carry hold")
            .unlocked
    );
    let guard_a = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        state.vault_for_login_export(
            binding_a.context.session_id.as_deref(),
            binding_a.context.launch_id.as_deref(),
        ),
    )
    .await
    .expect("launch A must reuse its live preflight carry hold without waiting on a second card")
    .expect("launch A receives its held single-use guard");
    assert!(guard_a.locks_on_drop());
    assert!(
        crate::provider::resolve_provider_account_credentials(
            &config,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile_id,
        )
        .is_ok(),
        "launch A reads its credentials cleanly using its original preflight hold"
    );
    drop(guard_a);

    // 4. Once Launch A finishes, all active claims are gone and the Vault relocks.
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault relocks once launch A drops its held guard")
            .unlocked
    );
}

async fn answer_user_domain_card(state: &KernelRuntimeState, card_id: &str, choice: &str) {
    state
        .with_interaction_answerer(&KernelCaller {
            caller_kind: KernelCallerKind::LocalClient,
            connection_class: Some(KernelConnectionClass::Terminal),
            ..KernelCaller::default()
        })
        .answer_terminal_runtime_interaction(
            "",
            card_id,
            choice,
            None,
            Some(&state.kernel_owner_user_id()),
            None,
            None,
            Some(KernelConnectionClass::Terminal),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn concurrent_grant_acquires_with_distinct_request_ids_tag_each_card_distinctly() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = Some(false);
    state.owned.config_projection.update(config);
    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let grant = state.insert_access_grant_for_test(runs[0].session_id());

    let request_ids = ["req-1", "req-2", "req-3"];
    let mut tasks = Vec::new();
    for rid in request_ids {
        let asking = state.clone();
        let grant = grant.clone();
        tasks.push(tokio::spawn(async move {
            acquisition(
                &asking,
                rent(rid, Some("small"), Some("south")),
                Some(&grant),
            )
            .await
        }));
    }

    let cards = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let open: Vec<_> = state
                .list_owner_interactions(&state.kernel_owner_user_id())
                .into_iter()
                .filter(|card| card.interaction_id.starts_with("machine-acquisition-"))
                .collect();
            if open.len() == 3 {
                break open;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("three distinct cards open for three distinct request_ids");

    for rid in request_ids {
        let expected_tag = format!(
            "machine-acquisition-r{}-",
            &format!(
                "{:x}",
                sha2::Sha256::digest(format!("request\0{rid}").as_bytes())
            )[..16]
        );
        let matching: Vec<_> = cards
            .iter()
            .filter(|card| card.interaction_id.starts_with(&expected_tag))
            .collect();
        assert_eq!(
            matching.len(),
            1,
            "expected exactly one card with prefix {expected_tag}, got {:?}",
            cards.iter().map(|c| &c.interaction_id).collect::<Vec<_>>()
        );
    }

    for card in &cards {
        answer_user_domain_card(&state, &card.interaction_id, "deny").await;
    }
    for task in tasks {
        assert!(task.await.unwrap().is_err());
    }
}

#[tokio::test]
async fn repeated_acquire_without_request_id_reuses_open_card_and_does_not_open_duplicate() {
    let service = service(
        vec![option("small", "south", true), option("big", "north", true)],
        &[],
    )
    .await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = Some(false);
    state.owned.config_projection.update(config);
    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let grant = state.insert_access_grant_for_test(runs[0].session_id());

    let anonymous_small = || MachineAcquisitionRequest::Acquire {
        request_id: None,
        class_id: Some("small".into()),
        region: Some("south".into()),
        timeout_s: None,
        purpose: None,
        logins: None,
    };

    let asking = state.clone();
    let grant_1 = grant.clone();
    let first =
        tokio::spawn(async move { acquisition(&asking, anonymous_small(), Some(&grant_1)).await });

    let first_card = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(card) = state
                .list_owner_interactions(&state.kernel_owner_user_id())
                .into_iter()
                .find(|card| card.interaction_id.starts_with("machine-acquisition-"))
            {
                break card.interaction_id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("first anonymous acquire opens one card");

    // Repeated acquire without request_id joins the open card instead of creating a duplicate.
    let second = tokio::time::timeout(
        Duration::from_secs(5),
        acquisition(&state, anonymous_small(), Some(&grant)),
    )
    .await
    .expect(
        "repeated anonymous acquire must return waiting_for_owner without opening a second card",
    );
    match second {
        Err(DaemonError::MachineRequest { code, message }) => {
            assert_eq!(
                code,
                super::super::owner_wait::WAITING_FOR_OWNER,
                "{message}"
            );
            assert!(
                message.contains(&first_card),
                "waiting_for_owner message should name open card {first_card}, got: {message}"
            );
        }
        other => panic!("expected waiting_for_owner for repeated anonymous acquire, got {other:?}"),
    }
    let open_after_repeat: Vec<_> = state
        .list_owner_interactions(&state.kernel_owner_user_id())
        .into_iter()
        .filter(|card| card.interaction_id.starts_with("machine-acquisition-"))
        .map(|card| card.interaction_id)
        .collect();
    assert_eq!(open_after_repeat, vec![first_card.clone()]);

    // A distinct anonymous acquire (different class/region) still opens its own separate card.
    let asking_big = state.clone();
    let grant_big = grant.clone();
    let distinct = tokio::spawn(async move {
        acquisition(
            &asking_big,
            MachineAcquisitionRequest::Acquire {
                request_id: None,
                class_id: Some("big".into()),
                region: Some("north".into()),
                timeout_s: None,
                purpose: None,
                logins: None,
            },
            Some(&grant_big),
        )
        .await
    });
    let big_card = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(card) = state
                .list_owner_interactions(&state.kernel_owner_user_id())
                .into_iter()
                .find(|card| {
                    card.interaction_id.starts_with("machine-acquisition-")
                        && card.interaction_id != first_card
                })
            {
                break card.interaction_id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("distinct anonymous acquire opens its own card");

    answer_user_domain_card(&state, &big_card, "deny").await;
    assert!(distinct.await.unwrap().is_err());

    answer_user_domain_card(&state, &first_card, "approve").await;
    let rented = first.await.unwrap().unwrap();
    assert_eq!(allocation_ref(&rented), "allocation-1");

    // Once the first card has closed, a later anonymous acquire opens a fresh card.
    let asking_after = state.clone();
    let grant_after = grant.clone();
    let after = tokio::spawn(async move {
        acquisition(&asking_after, anonymous_small(), Some(&grant_after)).await
    });
    let fresh_card = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(card) = state
                .list_owner_interactions(&state.kernel_owner_user_id())
                .into_iter()
                .find(|card| card.interaction_id.starts_with("machine-acquisition-"))
            {
                break card.interaction_id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("fresh anonymous acquire after previous card closed opens a new card");
    assert_ne!(fresh_card, first_card);
    answer_user_domain_card(&state, &fresh_card, "deny").await;
    assert!(after.await.unwrap().is_err());
}

#[tokio::test]
async fn concurrent_acquires_without_request_id_open_only_one_card() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = Some(false);
    state.owned.config_projection.update(config);
    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let grant = state.insert_access_grant_for_test(runs[0].session_id());

    let anon = || MachineAcquisitionRequest::Acquire {
        request_id: None,
        class_id: Some("small".into()),
        region: Some("south".into()),
        timeout_s: None,
        purpose: None,
        logins: None,
    };
    let (s1, g1) = (state.clone(), grant.clone());
    let (s2, g2) = (state.clone(), grant.clone());
    let mut t1 = tokio::spawn(async move { acquisition(&s1, anon(), Some(&g1)).await });
    let mut t2 = tokio::spawn(async move { acquisition(&s2, anon(), Some(&g2)).await });

    let (loser_result, winner_task) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            res = &mut t1 => (res.unwrap(), t2),
            res = &mut t2 => (res.unwrap(), t1),
        }
    })
    .await
    .expect("one concurrent anonymous acquire returns waiting_for_owner promptly");

    let open: Vec<_> = state
        .list_owner_interactions(&state.kernel_owner_user_id())
        .into_iter()
        .filter(|card| card.interaction_id.starts_with("machine-acquisition-"))
        .map(|card| card.interaction_id)
        .collect();
    assert_eq!(open.len(), 1, "must open only one card, got {open:?}");
    let single_card = open[0].clone();

    match loser_result {
        Err(DaemonError::MachineRequest { code, message }) => {
            assert_eq!(
                code,
                super::super::owner_wait::WAITING_FOR_OWNER,
                "{message}"
            );
            assert!(message.contains(&single_card), "{message}");
        }
        other => panic!("expected waiting_for_owner from concurrent duplicate, got {other:?}"),
    }

    answer_user_domain_card(&state, &single_card, "approve").await;
    let rented = winner_task.await.unwrap().unwrap();
    assert_eq!(allocation_ref(&rented), "allocation-1");
    assert_eq!(service.acquires.lock().unwrap().len(), 1);
}

/// Row 1868: the owner's card says what an order copies before anything is rented, the order carries
/// nothing the card does not name.
#[tokio::test]
async fn the_card_names_the_logins_an_order_copies() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, token, workspace) = agent_kernel(service.api_url.clone()).await;
    configure_locked_vault_login(&state, workspace.path());
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = Some(false);
    state.owned.config_projection.update(config);
    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(&token);
    let grant = state.insert_access_grant_for_test(runs[0].session_id());
    let asking = state.clone();
    let named = rent_with_vault_login(&state, "with-login");
    let order = tokio::spawn(async move { acquisition(&asking, named, Some(&grant)).await });
    let text = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(card) = state
                .owned
                .user_domain_interactions(&state.kernel_owner_user_id())
                .into_iter()
                .find(|card| card.id().starts_with("machine-acquisition-"))
            {
                break format!("{card:?}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the owner's card");
    order.abort();
    assert!(
        text.contains("These logins are copied to it: Claude"),
        "{text}"
    );
    assert!(text.contains("Vaulted Claude"), "{text}");
    assert!(service.acquires.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_order_without_logins_copies_none() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, _token, workspace) = agent_kernel(service.api_url.clone()).await;
    // A signed-in login on this kernel is not enough to copy it; its locked Vault is not even asked for.
    configure_locked_vault_login(&state, workspace.path());
    let rented = acquisition(&state, rent("r1", Some("small"), Some("south")), None)
        .await
        .unwrap();
    assert!(
        matches!(&rented, MachineAcquisitionResult::Acquired { logins, .. } if logins.is_empty()),
        "{rented:?}"
    );
    assert!(service.acquires.lock().unwrap()[0].get("logins").is_none());
    // The order stands: a retry cannot add a login to the machine it already has.
    let error = acquisition(&state, rent_with_vault_login(&state, "r1"), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("login"), "{error}");
    assert_eq!(service.acquires.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_unknown_login_is_refused_with_the_names_that_exist() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, _token, workspace) = agent_kernel(service.api_url.clone()).await;
    configure_locked_vault_login(&state, workspace.path());
    let MachineAcquisitionRequest::Acquire {
        logins: Some(known),
        ..
    } = rent_with_vault_login(&state, "known")
    else {
        panic!("a named login")
    };
    let error = acquisition(&state, rent_naming("r1", "codex", "work"), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("codex/work"), "{error}");
    assert!(
        error.contains(&format!("claude/{}", known[0].account_profile)),
        "{error}"
    );
    assert!(error.contains("Nothing was ordered"), "{error}");
    assert!(service.acquires.lock().unwrap().is_empty());
}

/// Rows 1868 and 1596: a normal Claude sign-in exists on this kernel, so the refusal says what it lacks
/// instead of calling it unknown.
#[tokio::test]
async fn a_normal_claude_sign_in_is_refused_with_what_it_needs() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, _token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profiles = state.provider_account_profile_registry();
    let plain = profiles.create_managed(owner, "claude", "Plain").unwrap();
    crate::test_support::authenticate_provider_account(
        profiles,
        owner,
        "claude",
        &plain.profile_id,
    )
    .unwrap();
    let error = acquisition(&state, rent_naming("r1", "claude", "Plain"), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(&format!("claude/{}", plain.profile_id)),
        "{error}"
    );
    assert!(error.contains("Create a Claude setup token"), "{error}");
    assert!(!error.contains("no signed-in login"), "{error}");
    assert!(service.acquires.lock().unwrap().is_empty());
}

/// The names a person sees order the login too: `default` and the account's label.
#[tokio::test]
async fn a_login_is_named_by_default_or_by_its_label() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, _token, workspace) = agent_kernel(service.api_url.clone()).await;
    let (vault_path, vault_pass) = configure_locked_vault_login(&state, workspace.path());
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let account = state
        .provider_account_profile_registry()
        .set_default(owner, "claude", "Vaulted Claude")
        .unwrap()
        .profile_id;
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        &vault_pass,
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    for (request_id, name) in [("by-default", "default"), ("by-label", "Vaulted Claude")] {
        acquisition(&state, rent_naming(request_id, "claude", name), None)
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let sent = service.acquires.lock().unwrap().last().unwrap()["logins"].clone();
        assert_eq!(
            sent,
            serde_json::json!([{"provider": "claude", "account_profile": account}]),
            "{name}"
        );
    }
    // A retry may name the same account in the other way.
    acquisition(
        &state,
        rent_naming("by-default", "claude", "Vaulted Claude"),
        None,
    )
    .await
    .expect("the same login under its other name");
    crate::secret::lock_chariox_encrypted_vault(&vault_path).ok();
}

#[tokio::test]
async fn an_order_with_too_many_logins_is_refused_before_the_owner_is_asked() {
    let service = service(vec![option("small", "south", true)], &[]).await;
    let (state, _token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let mut request = rent("r1", Some("small"), Some("south"));
    if let MachineAcquisitionRequest::Acquire { logins, .. } = &mut request {
        *logins = Some(
            (0..17)
                .map(|number| crate::local::MachineLogin {
                    provider: "codex".into(),
                    account_profile: format!("work-{number}"),
                })
                .collect(),
        );
    }
    let error = acquisition(&state, request, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("at most 16 logins"), "{error}");
    assert!(service.acquires.lock().unwrap().is_empty());
}
