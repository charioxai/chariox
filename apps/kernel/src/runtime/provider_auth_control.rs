use base64::Engine as _;
use rand::{distributions::Alphanumeric, Rng};

use crate::error::DaemonError;
use crate::local::provider_requests::{logout_provider_response, provider_auth_status_response};
use crate::local::{
    CancelProviderLoginRequest, GetProviderAuthStatusRequest, GetProviderLoginStatusRequest,
    LocalDaemonRequest, LocalDaemonResponse, LogoutProviderRequest, ProviderLoginProcessState,
    SendProviderLoginInputRequest, StartProviderLoginRequest,
};
use crate::provider::ProviderLoginStart;
use crate::runtime::state::KernelRuntimeState;

pub(super) struct ProviderAuthStart {
    pub response: LocalDaemonResponse,
    pub new_process: bool,
}

const PROVIDER_LOGIN_MONITOR_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(1_500);
use crate::runtime::claude_setup_token_login::{self, CLAUDE_SETUP_TOKEN_METHOD};
pub(crate) async fn execute_provider_auth_request(
    runtime_state: &KernelRuntimeState,
    command: &crate::runtime::command::KernelCommand,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let owner_user_id = runtime_state.provider_account_authority_owner_user_id(
        &crate::runtime::command::command_caller_user_id(command),
    );
    let result: Result<LocalDaemonResponse, DaemonError> = async {
        match request {
            LocalDaemonRequest::GetProviderAuthStatus(request) => {
                execute_get_provider_auth_status_request(runtime_state, &owner_user_id, request)
                    .await
            }
            LocalDaemonRequest::StartProviderLogin(request) => {
                // MP-08/MP-10/MP-11: browser/account enrollment uses the same
                // session interaction as the scoped TUI setup-token command.
                let target = if crate::provider::canonical_provider_family(&request.provider)
                    == Some("claude")
                    && matches!(request.method.as_deref(), None | Some("setup_token"))
                {
                    if let Some(session_id) = command.session_id.as_deref() {
                        Some((
                            session_id,
                            runtime_state
                                .vault_prompt_agent(
                                    session_id,
                                    command.agent_id.as_deref(),
                                    "Claude authorization",
                                )
                                .await?,
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let started = execute_start_provider_login_with_overwrite(
                    runtime_state,
                    &owner_user_id,
                    request,
                    true,
                )
                .await?;
                if let (
                    true,
                    Some((session_id, agent_id)),
                    LocalDaemonResponse::ProviderLoginStarted { login },
                ) = (started.new_process, target, &started.response)
                {
                    runtime_state.spawn_provider_login_workflow(
                        session_id,
                        &agent_id,
                        &owner_user_id,
                        login.clone(),
                    );
                }
                Ok(started.response)
            }
            LocalDaemonRequest::GetProviderLoginStatus(request) => {
                execute_get_provider_login_status_request(runtime_state, &owner_user_id, request)
                    .await
            }
            LocalDaemonRequest::SendProviderLoginInput(request) => {
                execute_send_provider_login_input_request(runtime_state, &owner_user_id, request)
                    .await
            }
            LocalDaemonRequest::SendProviderLoginVaultEntry(request) => {
                super::provider_login_vault_entry::execute_send_provider_login_vault_entry_request(
                    runtime_state,
                    command,
                    &owner_user_id,
                    request,
                )
                .await
            }
            LocalDaemonRequest::CancelProviderLogin(request) => {
                execute_cancel_provider_login_request(runtime_state, &owner_user_id, request).await
            }
            _ => Err(DaemonError::LocalTransport {
                operation: "provider auth request",
                message: "unsupported provider auth request".to_string(),
            }),
        }
    }
    .await;
    if let Err(error) = &result {
        crate::logging::warn_with_fields(
            "daemon.provider_login",
            "Provider sign-in request failed",
            serde_json::json!({ "error": error.to_string() }),
        );
    }
    result
}

pub(crate) async fn execute_get_provider_auth_status_request(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    request: GetProviderAuthStatusRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let registry = runtime_state.provider_account_profile_registry().clone();
    let owner_user_id = owner_user_id.to_string();
    let config = runtime_state.config_snapshot().await;
    let (result, changed, after) = tokio::task::spawn_blocking(move || {
        let before = registry
            .get(&owner_user_id, &request.provider, &request.account_profile)
            .ok();
        let provider = request.provider.clone();
        let profile_id = request.account_profile.clone();
        let result = provider_auth_status_response(&registry, &owner_user_id, request, &config);
        let after = registry.get(&owner_user_id, &provider, &profile_id).ok();
        (result, before != after, after)
    })
    .await
    .map_err(|error| provider_auth_task_error("get provider auth status", error))?;
    if changed {
        runtime_state
            .with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
            .await;
        runtime_state.record_room_list_change();
    }
    if let Some(profile) = after {
        runtime_state
            .reconcile_provider_account_sign_in_notice(&profile)
            .await?;
    }
    result
}

async fn reconcile_running_terminal_provider_auth(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    provider: &str,
) -> Result<(), DaemonError> {
    let records = runtime_state
        .provider_login_process_store()
        .running_for_owner_provider(owner_user_id, provider);
    for record in records {
        let request = GetProviderLoginStatusRequest {
            login_id: record.login_id.clone(),
        };
        if execute_get_provider_login_status_request(runtime_state, owner_user_id, request)
            .await
            .is_err()
        {
            let _ = runtime_state
                .retry_process_retirement({
                    let login_id = record.login_id.clone();
                    move |app| app.pty_mut().remove_process(&login_id)
                })
                .await;
            runtime_state.provider_login_process_store().set_state(
                owner_user_id,
                &record.login_id,
                ProviderLoginProcessState::Failed,
                crate::session::unix_epoch_ms(),
            )?;
        }
    }
    Ok(())
}

async fn start_terminal_provider_auth(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    provider: String,
    account_profile: String,
    operation: crate::runtime::state::ProviderAuthProcessOperation,
    method: Option<String>,
    overwrite: bool,
) -> Result<ProviderAuthStart, DaemonError> {
    let provider = crate::provider::canonical_provider_family(&provider)
        .ok_or_else(|| provider_login_error("unsupported provider"))?;
    if operation == crate::runtime::state::ProviderAuthProcessOperation::Login
        && !crate::provider::provider_descriptor(provider)
            .is_some_and(|descriptor| descriptor.capabilities.native_login_command)
    {
        return Err(provider_login_error(format!(
            "provider `{provider}` does not expose a provider-native login command"
        )));
    }
    if operation == crate::runtime::state::ProviderAuthProcessOperation::Logout
        && provider != "opencode"
    {
        return Err(provider_login_error(format!(
            "provider `{provider}` does not require an interactive logout workflow"
        )));
    }
    let _start_serial = runtime_state
        .provider_login_process_store()
        .serialize_start()
        .await;
    reconcile_running_terminal_provider_auth(runtime_state, owner_user_id, provider).await?;
    let registry = runtime_state.provider_account_profile_registry();
    let profile = registry.get(owner_user_id, provider, &account_profile)?;
    if provider == "claude"
        && operation == crate::runtime::state::ProviderAuthProcessOperation::Login
    {
        let login_kind = if method.as_deref() == Some(CLAUDE_SETUP_TOKEN_METHOD) {
            "terminal_setup_token"
        } else {
            "terminal"
        };
        if let Some(existing) = runtime_state
            .provider_login_process_store()
            .running_for_owner_provider(owner_user_id, provider)
            .into_iter()
            .find(|record| {
                record.account_profile == profile.profile_id
                    && record.operation == operation
                    && record.start.login_kind == login_kind
            })
        {
            if existing
                .setup_token
                .as_ref()
                .is_some_and(|login| login.overwrite != overwrite)
            {
                return Err(provider_login_error("A sign-in with a different replacement choice is already running. Finish or cancel it first."));
            }
            return Ok(ProviderAuthStart {
                response: LocalDaemonResponse::ProviderLoginStarted {
                    login: existing.start,
                },
                new_process: false,
            });
        }
    }
    let environment = registry.resolve_environment(owner_user_id, provider, &profile.profile_id)?;
    let credential_scope = provider_auth_credential_scope(
        provider,
        &profile.profile_id,
        environment.get("CLAUDE_CONFIG_DIR").map(String::as_str),
    );
    let login_id = format!(
        "provider-login-{}",
        rand::thread_rng()
            .sample_iter(&Alphanumeric)
            .take(16)
            .map(char::from)
            .collect::<String>()
            .to_lowercase()
    );
    let now_ms = crate::session::unix_epoch_ms();
    let setup_token = provider == "claude" && method.as_deref() == Some(CLAUDE_SETUP_TOKEN_METHOD);
    if provider == "claude" && !setup_token {
        let registry = registry.clone();
        let owner = owner_user_id.to_string();
        let profile_id = profile.profile_id.clone();
        tokio::task::spawn_blocking(move || {
            registry.discard_shared_login(&owner, "claude", &profile_id)
        })
        .await
        .map_err(|error| provider_auth_task_error("discard copied Claude login", error))??;
    }
    let workflow = ProviderLoginStart {
        provider: provider.to_string(),
        account_profile: profile.profile_id.clone(),
        login_kind: match operation {
            crate::runtime::state::ProviderAuthProcessOperation::Login if setup_token => {
                "terminal_setup_token".to_string()
            }
            crate::runtime::state::ProviderAuthProcessOperation::Login => "terminal".to_string(),
            crate::runtime::state::ProviderAuthProcessOperation::Logout => {
                "terminal_logout".to_string()
            }
        },
        login_id: Some(login_id.clone()),
        auth_url: None,
        verification_url: None,
        user_code: None,
    };
    let setup_login = setup_token.then(|| {
        let mut login = crate::runtime::state::ClaudeSetupTokenLogin::default();
        login.overwrite = overwrite;
        login
    });
    let opencode_console_before = (provider == "opencode"
        && operation == crate::runtime::state::ProviderAuthProcessOperation::Login)
        .then(|| crate::local::provider_requests::opencode_console_key_fingerprints(&environment));
    let opencode_services_before = if provider == "opencode"
        && operation == crate::runtime::state::ProviderAuthProcessOperation::Logout
    {
        let snapshot_env = environment.clone();
        tokio::task::spawn_blocking(move || {
            crate::local::provider_requests::opencode_service_snapshot(&snapshot_env)
        })
        .await
        .ok()
    } else {
        None
    };
    let cleanup_profile_on_duplicate = operation
        == crate::runtime::state::ProviderAuthProcessOperation::Login
        && profile_eligible_for_duplicate_cleanup(&profile);
    let record = crate::runtime::state::ProviderLoginProcessRecord {
        owner_user_id: owner_user_id.to_string(),
        kernel_id: runtime_state.provider_login_kernel_id(),
        provider: provider.to_string(),
        account_profile: profile.profile_id.clone(),
        credential_scope,
        login_id: login_id.clone(),
        start: workflow.clone(),
        state: ProviderLoginProcessState::Running,
        backend: crate::runtime::state::ProviderLoginProcessBackend::Terminal,
        operation,
        login_method: method.clone(),
        cleanup_profile_on_duplicate,
        opencode_console_before,
        opencode_services_before,
        opencode_companion_synced: false,
        setup_token: setup_login.clone(),
        vault_origin: if operation == crate::runtime::state::ProviderAuthProcessOperation::Login {
            crate::account_profile::provider_enrollment_vault_origin(provider, method.as_deref())
        } else {
            None
        },
        typed_secret: None,
        codex_device_login: None,
        serial: std::sync::Arc::new(tokio::sync::Mutex::new(())),
        code_submitted: false,
        message: None,
        output: Vec::new(),
        started_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let _serial = std::sync::Arc::clone(&record.serial).lock_owned().await;
    let launch = super::provider_login_terminal::launch(
        provider,
        operation,
        method.as_deref(),
        environment,
    )?;
    runtime_state
        .provider_login_process_store()
        .insert(record.clone())?;
    let spawn = super::provider_login_terminal::spawn(runtime_state, &record, launch).await;
    if let Err(error) = spawn {
        runtime_state
            .provider_login_process_store()
            .remove(&login_id);
        return Err(error);
    }
    spawn_provider_login_monitor(runtime_state, owner_user_id, &login_id);
    Ok(ProviderAuthStart {
        new_process: true,
        response: if operation == crate::runtime::state::ProviderAuthProcessOperation::Login {
            LocalDaemonResponse::ProviderLoginStarted { login: workflow }
        } else {
            LocalDaemonResponse::ProviderLogoutStarted { logout: workflow }
        },
    })
}

pub(super) fn terminal_provider_auth_args(
    provider: &str,
    operation: crate::runtime::state::ProviderAuthProcessOperation,
    method: Option<&str>,
) -> Vec<String> {
    match (provider, operation, method) {
        (
            "claude",
            crate::runtime::state::ProviderAuthProcessOperation::Login,
            Some(CLAUDE_SETUP_TOKEN_METHOD) | None,
        ) => vec!["setup-token".to_string()],
        (
            "opencode",
            crate::runtime::state::ProviderAuthProcessOperation::Login,
            Some("opencode_go_api_key"),
        ) => vec![
            "auth".to_string(),
            "login".to_string(),
            "--provider".to_string(),
            "opencode-go".to_string(),
            "--method".to_string(),
            "API key".to_string(),
        ],
        (
            "opencode",
            crate::runtime::state::ProviderAuthProcessOperation::Login,
            Some("opencode_zen_api_key"),
        ) => vec![
            "auth".to_string(),
            "login".to_string(),
            "--provider".to_string(),
            "opencode".to_string(),
            "--method".to_string(),
            "API key".to_string(),
        ],
        (_, crate::runtime::state::ProviderAuthProcessOperation::Login, _) => {
            vec!["auth".to_string(), "login".to_string()]
        }
        (_, crate::runtime::state::ProviderAuthProcessOperation::Logout, _) => {
            vec!["auth".to_string(), "logout".to_string()]
        }
    }
}

pub(crate) async fn execute_get_provider_login_status_request(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    request: GetProviderLoginStatusRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let (_serial, record) =
        serialized_login_record(runtime_state, owner_user_id, &request.login_id).await?;
    if record.state != ProviderLoginProcessState::Running {
        return Ok(LocalDaemonResponse::ProviderLoginStatus {
            login: record.status(),
        });
    }
    let now_ms = crate::session::unix_epoch_ms();
    if now_ms.saturating_sub(record.started_at_ms)
        >= crate::runtime::state::PROVIDER_LOGIN_TIMEOUT_MS
    {
        if record.backend == crate::runtime::state::ProviderLoginProcessBackend::CodexAppServer {
            if let Err(error) = cancel_codex_login(
                runtime_state,
                owner_user_id,
                &record.account_profile,
                &request.login_id,
            )
            .await
            {
                crate::logging::warn_with_fields(
                    "provider.account",
                    "timed-out provider login cleanup failed",
                    serde_json::json!({
                        "provider": record.provider,
                        "account_profile": record.account_profile,
                        "login_id": request.login_id,
                        "error": error.to_string(),
                    }),
                );
            }
        } else {
            let _ = runtime_state
                .retry_process_retirement({
                    let login_id = request.login_id.clone();
                    move |app| app.pty_mut().remove_process(&login_id)
                })
                .await;
        }
        runtime_state.provider_login_process_store().append_note(
            owner_user_id,
            &request.login_id,
            "Provider login timed out after 10 minutes.\n",
            now_ms,
        )?;
        let timeout_message =
            if record.operation == crate::runtime::state::ProviderAuthProcessOperation::Logout {
                "Sign-out timed out. Please try again."
            } else {
                "Sign-in timed out. Please try again."
            };
        runtime_state.provider_login_process_store().set_message(
            owner_user_id,
            &request.login_id,
            timeout_message,
            now_ms,
        )?;
        let login = runtime_state.provider_login_process_store().set_state(
            owner_user_id,
            &request.login_id,
            ProviderLoginProcessState::Failed,
            now_ms,
        )?;
        return Ok(LocalDaemonResponse::ProviderLoginStatus { login });
    }
    if record.awaits_vault_passphrase() {
        return Ok(LocalDaemonResponse::ProviderLoginStatus {
            login: record.status(),
        });
    }
    if record.backend == crate::runtime::state::ProviderLoginProcessBackend::CodexAppServer {
        let session = record.codex_device_login.clone().ok_or_else(|| {
            provider_login_error(
                "The Codex device sign-in is no longer connected; start sign-in again",
            )
        })?;
        let completion = tokio::task::spawn_blocking(move || {
            session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .poll_completion()
        })
        .await
        .map_err(|error| provider_auth_task_error("observe Codex device sign-in", error))?;
        match completion {
            Ok(None) => {
                return Ok(LocalDaemonResponse::ProviderLoginStatus {
                    login: record.status(),
                })
            }
            Ok(Some(true)) => {}
            Ok(Some(false)) | Err(_) => {
                runtime_state.provider_login_process_store().set_message(
                    owner_user_id,
                    &request.login_id,
                    "Codex could not complete this device sign-in; start sign-in again.",
                    now_ms,
                )?;
                let login = runtime_state.provider_login_process_store().set_state(
                    owner_user_id,
                    &request.login_id,
                    ProviderLoginProcessState::Failed,
                    now_ms,
                )?;
                return Ok(LocalDaemonResponse::ProviderLoginStatus { login });
            }
        }
        let registry = runtime_state.provider_account_profile_registry().clone();
        let owner = owner_user_id.to_string();
        let profile_id = record.account_profile.clone();
        let config = runtime_state.config_snapshot().await;
        let refresh_result = tokio::task::spawn_blocking(move || {
            let refreshed =
                crate::local::provider_requests::refresh_provider_account_profile_with_config(
                    &registry,
                    &owner,
                    "codex",
                    &profile_id,
                    &config,
                )?;
            refresh_provider_account_family_after_login(
                &registry,
                &owner,
                "codex",
                &profile_id,
                refreshed,
                |candidate_profile_id| {
                    crate::local::provider_requests::refresh_provider_account_profile_with_config(
                        &registry,
                        &owner,
                        "codex",
                        candidate_profile_id,
                        &config,
                    )
                },
            )
        })
        .await
        .map_err(|error| provider_auth_task_error("refresh Codex login", error))?;
        let mut status = record.status();
        let authenticated = match refresh_result {
            Ok(profile) => {
                profile.auth_state
                    == crate::account_profile::ProviderAccountAuthState::Authenticated
            }
            Err(error) => {
                let is_duplicate = matches!(error, DaemonError::DuplicateProviderAccount { .. });
                if is_duplicate {
                    let cleanup_registry =
                        runtime_state.provider_account_profile_registry().clone();
                    let cleanup_owner = owner_user_id.to_string();
                    let cleanup_profile = record.account_profile.clone();
                    let remove_profile = record.cleanup_profile_on_duplicate;
                    let _ = tokio::task::spawn_blocking(move || {
                        cleanup_duplicate_login_profile(
                            &cleanup_registry,
                            &cleanup_owner,
                            "codex",
                            &cleanup_profile,
                            remove_profile,
                        );
                    })
                    .await;
                    runtime_state.record_room_list_change();
                    runtime_state.provider_login_process_store().set_message(
                        owner_user_id,
                        &request.login_id,
                        &error.to_string(),
                        now_ms,
                    )?;
                    status = runtime_state.provider_login_process_store().set_state(
                        owner_user_id,
                        &request.login_id,
                        ProviderLoginProcessState::Failed,
                        now_ms,
                    )?;
                } else {
                    status = append_provider_login_refresh_failure(
                        runtime_state,
                        owner_user_id,
                        &request.login_id,
                        crate::runtime::state::ProviderAuthProcessOperation::Login,
                        &error,
                    )?;
                    let rejected = runtime_state
                        .provider_account_profile_registry()
                        .get(owner_user_id, "codex", &record.account_profile)
                        .is_ok_and(|profile| {
                            profile.auth_state
                                == crate::account_profile::ProviderAccountAuthState::Error
                        });
                    if rejected {
                        status = runtime_state.provider_login_process_store().set_state(
                            owner_user_id,
                            &request.login_id,
                            ProviderLoginProcessState::Failed,
                            now_ms,
                        )?;
                    }
                }
                false
            }
        };
        let login = if authenticated {
            let profile = runtime_state.provider_account_profile_registry().get(
                owner_user_id,
                "codex",
                &record.account_profile,
            )?;
            runtime_state.clear_provider_account_sign_in_notice(&profile)?;
            let login = runtime_state.provider_login_process_store().set_state(
                owner_user_id,
                &request.login_id,
                ProviderLoginProcessState::Succeeded,
                now_ms,
            )?;
            runtime_state
                .with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
                .await;
            login
        } else {
            status
        };
        return Ok(LocalDaemonResponse::ProviderLoginStatus { login });
    }
    let (chunks, process_state) = runtime_state
        .with_app_side_effect(|app| {
            let chunks = app.pty_mut().drain_output(&request.login_id)?;
            let state = app.pty_mut().poll_process_state(&request.login_id)?;
            Ok::<_, DaemonError>((chunks, state))
        })
        .await?;
    let mut status = runtime_state.provider_login_process_store().append_output(
        owner_user_id,
        &request.login_id,
        chunks.into_iter().map(|chunk| chunk.bytes),
        crate::session::unix_epoch_ms(),
    )?;
    if let Some(login) = super::provider_login_terminal::reconcile_failed_claude_login(
        runtime_state,
        owner_user_id,
        &record,
        &process_state,
        &status,
    )
    .await?
    {
        return Ok(LocalDaemonResponse::ProviderLoginStatus { login });
    }
    if record.code_submitted
        && !process_state.is_exited()
        && record
            .setup_token
            .as_ref()
            .is_some_and(|login| login.expects_retry())
    {
        runtime_state
            .provider_login_process_store()
            .prepare_setup_code_retry(
                owner_user_id,
                &request.login_id,
                crate::session::unix_epoch_ms(),
            )?;
        if let Err(error) = runtime_state
            .with_app_side_effect(|app| app.pty_mut().write_input(&request.login_id, b"\r"))
            .await
        {
            runtime_state.provider_login_process_store().set_message(
                owner_user_id,
                &request.login_id,
                "Could not restart sign-in. Cancel this attempt and try again.",
                crate::session::unix_epoch_ms(),
            )?;
            runtime_state.provider_login_process_store().set_state(
                owner_user_id,
                &request.login_id,
                ProviderLoginProcessState::Failed,
                crate::session::unix_epoch_ms(),
            )?;
            return Err(error);
        }
        return Ok(LocalDaemonResponse::ProviderLoginStatus {
            login: runtime_state
                .provider_login_process_store()
                .record_for_owner(owner_user_id, &request.login_id)?
                .status(),
        });
    }
    if record.setup_token.is_some() {
        let login = claude_setup_token_login::reconcile(
            runtime_state,
            owner_user_id,
            &record,
            &process_state,
            status,
        )
        .await?;
        return Ok(LocalDaemonResponse::ProviderLoginStatus { login });
    }
    if process_state.is_exited() && status.state == ProviderLoginProcessState::Running {
        if record.provider == "opencode"
            && record.operation == crate::runtime::state::ProviderAuthProcessOperation::Login
            && matches!(
                process_state,
                crate::pty::PtyProcessState::Exited {
                    exit_code: Some(0),
                    ..
                }
            )
            && runtime_state
                .provider_login_process_store()
                .claim_opencode_companion_sync(owner_user_id, &record.login_id)
        {
            super::opencode_console_login::sync_companion_service(
                runtime_state,
                owner_user_id,
                &record,
            )
            .await;
        }
        let registry = runtime_state.provider_account_profile_registry().clone();
        let owner = owner_user_id.to_string();
        let provider = record.provider.clone();
        let profile = record.account_profile.clone();
        let login_method = record.login_method.clone();
        let opencode_console_before = record.opencode_console_before;
        let opencode_services_before = record.opencode_services_before.clone();
        let config = runtime_state.config_snapshot().await;
        let refresh_result = tokio::task::spawn_blocking(move || {
            // Observe any already-authenticated Antigravity siblings missing their account ID
            // BEFORE validating the newly logged-in profile, so existing non-default profiles
            // always retain ownership and a duplicate login is rejected naming them.
            if record.operation == crate::runtime::state::ProviderAuthProcessOperation::Login
                && provider == "antigravity"
            {
                if let Ok(siblings) =
                    registry.antigravity_profiles_missing_account_id(&owner, &profile)
                {
                    for sibling_profile_id in siblings {
                        let _ =
                            crate::local::provider_requests::refresh_provider_account_profile_with_config(
                                &registry,
                                &owner,
                                &provider,
                                &sibling_profile_id,
                                &config,
                            );
                    }
                }
            }
            let environment = registry
                .resolve_environment(&owner, &provider, &profile)
                .ok();
            let sync_opencode_companion = record.operation
                == crate::runtime::state::ProviderAuthProcessOperation::Login
                && !(provider == "opencode"
                    && matches!(login_method.as_deref(), Some("terminal") | None)
                    && opencode_console_before.is_some_and(|(before_go, before_zen)| {
                        environment.as_ref().is_some_and(|env| {
                            let (after_go, after_zen) =
                                crate::local::provider_requests::opencode_console_key_fingerprints(
                                    env,
                                );
                            after_go == before_go && after_zen == before_zen
                        })
                    }));
            let refreshed =
                crate::local::provider_requests::refresh_provider_account_profile_after_login(
                    &registry,
                    &owner,
                    &provider,
                    &profile,
                    &config,
                    sync_opencode_companion,
                )?;
            let login_authenticated = provider_login_profile_authenticated(
                record.operation,
                &provider,
                login_method.as_deref(),
                opencode_console_before,
                environment.as_ref(),
                &refreshed,
            );
            let logout_service_removed = opencode_logout_removed_service(
                record.operation,
                &provider,
                opencode_services_before.as_ref(),
                environment.as_ref(),
                &refreshed,
            );
            if record.operation == crate::runtime::state::ProviderAuthProcessOperation::Login
                && login_authenticated
            {
                let refreshed = refresh_provider_account_family_after_login(
                    &registry,
                    &owner,
                    &provider,
                    &profile,
                    refreshed,
                    |candidate_profile_id| {
                        crate::local::provider_requests::refresh_provider_account_profile_with_config(
                            &registry,
                            &owner,
                            &provider,
                            candidate_profile_id,
                            &config,
                        )
                    },
                )?;
                let final_authenticated = provider_login_profile_authenticated(
                    record.operation,
                    &provider,
                    login_method.as_deref(),
                    opencode_console_before,
                    environment.as_ref(),
                    &refreshed,
                );
                Ok((refreshed, final_authenticated, false))
            } else {
                Ok((refreshed, login_authenticated, logout_service_removed))
            }
        })
        .await
        .map_err(|error| provider_auth_task_error("refresh provider login", error))?;
        let (
            authenticated,
            has_remaining_services,
            logout_service_removed,
            refresh_error,
            duplicate_rejection,
        ) = match refresh_result {
            Ok((profile, login_authenticated, logout_service_removed)) => (
                login_authenticated,
                !profile.services.is_empty(),
                logout_service_removed,
                None,
                false,
            ),
            Err(error) => {
                let duplicate_rejection =
                    matches!(error, DaemonError::DuplicateProviderAccount { .. });
                if !duplicate_rejection {
                    append_provider_login_refresh_failure(
                        runtime_state,
                        owner_user_id,
                        &request.login_id,
                        record.operation,
                        &error,
                    )?;
                }
                (
                    false,
                    false,
                    false,
                    Some(error.to_string()),
                    duplicate_rejection,
                )
            }
        };
        if duplicate_rejection
            && record.operation == crate::runtime::state::ProviderAuthProcessOperation::Login
        {
            let cleanup_registry = runtime_state.provider_account_profile_registry().clone();
            let cleanup_owner = owner_user_id.to_string();
            let cleanup_provider = record.provider.clone();
            let cleanup_profile = record.account_profile.clone();
            let remove_profile = record.cleanup_profile_on_duplicate;
            let _ = tokio::task::spawn_blocking(move || {
                cleanup_duplicate_login_profile(
                    &cleanup_registry,
                    &cleanup_owner,
                    &cleanup_provider,
                    &cleanup_profile,
                    remove_profile,
                );
            })
            .await;
            runtime_state.record_room_list_change();
        }
        let succeeded = provider_auth_process_succeeded(
            record.operation,
            authenticated,
            refresh_error.is_some(),
            logout_service_removed,
        );
        let now_ms = crate::session::unix_epoch_ms();
        if succeeded && record.provider == "opencode" {
            crate::provider::invalidate_opencode_account_endpoint(
                owner_user_id,
                &record.account_profile,
            );
        }
        if should_mark_provider_profile_logged_out(
            succeeded,
            record.operation,
            authenticated,
            has_remaining_services,
        ) {
            let _ = runtime_state
                .provider_account_profile_registry()
                .mark_logged_out(owner_user_id, &record.provider, &record.account_profile);
        } else if succeeded
            && record.operation == crate::runtime::state::ProviderAuthProcessOperation::Login
        {
            if let Ok(profile) = runtime_state.provider_account_profile_registry().get(
                owner_user_id,
                &record.provider,
                &record.account_profile,
            ) {
                let _ = runtime_state.clear_provider_account_sign_in_notice(&profile);
            }
        } else if !succeeded {
            let message = match refresh_error.as_deref() {
                Some(error) if !error.trim().is_empty() => error,
                _ if record.operation
                    == crate::runtime::state::ProviderAuthProcessOperation::Logout =>
                {
                    "Sign-out could not finish. Please try again."
                }
                _ => "Sign-in could not finish. Please try again.",
            };
            runtime_state.provider_login_process_store().set_message(
                owner_user_id,
                &request.login_id,
                message,
                now_ms,
            )?;
        }
        status = runtime_state.provider_login_process_store().set_state(
            owner_user_id,
            &request.login_id,
            if succeeded {
                ProviderLoginProcessState::Succeeded
            } else {
                ProviderLoginProcessState::Failed
            },
            now_ms,
        )?;
        if succeeded {
            runtime_state
                .with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
                .await;
        }
        let _ = runtime_state
            .retry_process_retirement({
                let login_id = request.login_id.clone();
                move |app| app.pty_mut().remove_process(&login_id)
            })
            .await;
    }
    Ok(LocalDaemonResponse::ProviderLoginStatus { login: status })
}

fn should_mark_provider_profile_logged_out(
    succeeded: bool,
    operation: crate::runtime::state::ProviderAuthProcessOperation,
    authenticated: bool,
    has_remaining_services: bool,
) -> bool {
    succeeded
        && operation == crate::runtime::state::ProviderAuthProcessOperation::Logout
        && !authenticated
        && !has_remaining_services
}

fn profile_eligible_for_duplicate_cleanup(
    profile: &crate::account_profile::ProviderAccountProfile,
) -> bool {
    !profile.is_default
        && profile.origin == crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated
        && matches!(
            profile.auth_state,
            crate::account_profile::ProviderAccountAuthState::Unknown
                | crate::account_profile::ProviderAccountAuthState::NotConfigured
        )
        && profile.last_validated_at_ms.is_none()
}

/// Remove local credentials written by a rejected duplicate login without revoking
/// the existing profile's server-side grant, and delete brand-new profiles so no
/// broken profile is left behind.
fn cleanup_duplicate_login_profile(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
    remove_profile: bool,
) {
    if provider == "antigravity" {
        crate::provider::invalidate_antigravity_account_catalog(owner_user_id, profile_id);
        if let Ok(environment) = registry.resolve_environment(owner_user_id, provider, profile_id) {
            if let Some(gemini_dir) = environment
                .get("ANTIGRAVITY_GEMINI_DIR")
                .map(String::as_str)
                .filter(|dir| !dir.is_empty())
            {
                let app_data_dir = std::path::Path::new(gemini_dir).join("antigravity-acp");
                for relative in [
                    "antigravity-oauth-token",
                    "jetski_state.pbtxt",
                    "cache/default_project_id.txt",
                    "cache/acp-auth-state.json",
                ] {
                    let _ = std::fs::remove_file(app_data_dir.join(relative));
                }
            }
        }
    }
    if remove_profile
        && registry
            .delete_managed_profile_data(owner_user_id, provider, profile_id, profile_id)
            .is_ok()
    {
        return;
    }
    let _ = registry.mark_logged_out(owner_user_id, provider, profile_id);
}

fn provider_login_profile_authenticated(
    operation: crate::runtime::state::ProviderAuthProcessOperation,
    provider: &str,
    login_method: Option<&str>,
    opencode_console_before: Option<crate::runtime::state::OpenCodeConsoleKeyFingerprints>,
    environment: Option<&std::collections::BTreeMap<String, String>>,
    profile: &crate::account_profile::ProviderAccountProfile,
) -> bool {
    use crate::account_profile::ProviderAccountAuthState;
    if operation == crate::runtime::state::ProviderAuthProcessOperation::Login
        && provider == "opencode"
    {
        let required_service = match login_method {
            Some("opencode_go_api_key") => Some("opencode-go"),
            Some("opencode_zen_api_key") => Some("opencode"),
            Some("terminal") | None => {
                if let (Some((before_go, before_zen)), Some(env)) =
                    (opencode_console_before, environment)
                {
                    let (after_go, after_zen) =
                        crate::local::provider_requests::opencode_console_key_fingerprints(env);
                    let go_changed = after_go.is_some() && after_go != before_go;
                    let zen_changed = after_zen.is_some() && after_zen != before_zen;
                    if go_changed && !zen_changed {
                        Some("opencode-go")
                    } else if zen_changed && !go_changed {
                        Some("opencode")
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(service_id) = required_service {
            return profile.services.iter().any(|service| {
                service.service_id == service_id
                    && service.auth_state == ProviderAccountAuthState::Authenticated
            });
        }
    }
    profile.auth_state == ProviderAccountAuthState::Authenticated
}

fn opencode_logout_removed_service(
    operation: crate::runtime::state::ProviderAuthProcessOperation,
    provider: &str,
    services_before: Option<&crate::local::provider_requests::OpenCodeServiceSnapshot>,
    environment: Option<&std::collections::BTreeMap<String, String>>,
    profile: &crate::account_profile::ProviderAccountProfile,
) -> bool {
    if operation != crate::runtime::state::ProviderAuthProcessOperation::Logout
        || provider != "opencode"
    {
        return false;
    }
    let Some(before) = services_before else {
        return false;
    };
    if before.is_empty() {
        return false;
    }
    let after = environment
        .map(crate::local::provider_requests::opencode_service_snapshot)
        .unwrap_or_else(
            || crate::local::provider_requests::OpenCodeServiceSnapshot {
                auth_json_ids: profile
                    .services
                    .iter()
                    .map(|service| service.service_id.clone())
                    .collect(),
                cli_entries: None,
            },
        );
    before.removed_compared_to(&after)
}

fn provider_auth_process_succeeded(
    operation: crate::runtime::state::ProviderAuthProcessOperation,
    authenticated: bool,
    refresh_failed: bool,
    logout_service_removed: bool,
) -> bool {
    if operation == crate::runtime::state::ProviderAuthProcessOperation::Logout {
        refresh_failed || !authenticated || logout_service_removed
    } else {
        !refresh_failed && authenticated
    }
}

fn refresh_provider_account_family_after_login<F>(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    account_profile: &str,
    initial: crate::account_profile::ProviderAccountProfile,
    mut refresh: F,
) -> Result<crate::account_profile::ProviderAccountProfile, DaemonError>
where
    F: FnMut(&str) -> Result<crate::account_profile::ProviderAccountProfile, DaemonError>,
{
    if initial.auth_state != crate::account_profile::ProviderAccountAuthState::Authenticated {
        return Ok(initial);
    }
    let mut siblings = registry
        .list_bindings(owner_user_id, provider)?
        .into_iter()
        .filter(|profile| profile.profile_id != account_profile)
        .collect::<Vec<_>>();
    siblings.sort_by_key(|profile| (!profile.is_default, profile.profile_id.clone()));
    for sibling in siblings {
        if let Err(error) = refresh(&sibling.profile_id) {
            crate::logging::warn_with_fields(
                "provider.account",
                "provider sibling account refresh failed after login",
                serde_json::json!({
                    "provider": provider,
                    "account_profile": sibling.profile_id,
                    "error": error.to_string(),
                }),
            );
        }
    }
    let reconciled = registry.get(owner_user_id, provider, account_profile)?;
    if reconciled.auth_state == crate::account_profile::ProviderAccountAuthState::Error {
        refresh(account_profile)
    } else {
        Ok(reconciled)
    }
}

fn append_provider_login_refresh_failure(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    login_id: &str,
    operation: crate::runtime::state::ProviderAuthProcessOperation,
    error: &DaemonError,
) -> Result<crate::local::ProviderLoginStatus, DaemonError> {
    runtime_state.provider_login_process_store().append_note(
        owner_user_id,
        login_id,
        &provider_auth_refresh_failure_message(operation, error),
        crate::session::unix_epoch_ms(),
    )
}

fn provider_auth_refresh_failure_message(
    operation: crate::runtime::state::ProviderAuthProcessOperation,
    error: &DaemonError,
) -> String {
    if operation == crate::runtime::state::ProviderAuthProcessOperation::Logout {
        format!("Provider logout completed; verification is temporarily unavailable: {error}\n")
    } else {
        format!("Provider account validation failed: {error}\n")
    }
}

pub(crate) async fn execute_send_provider_login_input_request(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    request: SendProviderLoginInputRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let (_serial, record) =
        serialized_login_record(runtime_state, owner_user_id, &request.login_id).await?;
    if record.state != ProviderLoginProcessState::Running {
        return Err(provider_login_error("provider login is not running"));
    }
    if record.backend != crate::runtime::state::ProviderLoginProcessBackend::Terminal {
        return Err(provider_login_error(
            "Codex device login does not accept terminal input",
        ));
    }
    let encoded = zeroize::Zeroizing::new(request.data_base64);
    let mut data = zeroize::Zeroizing::new(
        base64::engine::general_purpose::STANDARD
            .decode(encoded.as_bytes())
            .map_err(|_| provider_login_error("provider login input is not valid base64"))?,
    );
    if data.len() > 8 * 1024 {
        return Err(provider_login_error("provider login input is too large"));
    }
    if record.awaits_vault_passphrase() {
        claude_setup_token_login::submit_vault_passphrase(
            runtime_state,
            owner_user_id,
            &record,
            &data,
        )
        .await?;
        return Ok(LocalDaemonResponse::ProviderLoginInputSent {
            login_id: request.login_id,
            byte_count: data.len(),
        });
    }
    if record
        .setup_token
        .as_ref()
        .is_some_and(|login| login.awaiting_new_challenge())
    {
        return Err(provider_login_error(
            "A new sign-in link is opening. Try again in a moment.",
        ));
    }
    let authorization_code = record.provider == "claude"
        && record
            .setup_token
            .as_ref()
            .is_none_or(|login| login.expects_authorization_code());
    if authorization_code {
        data = super::provider_login_input::claude_authorization_input(&data)?;
    }
    if let Some(login) = record.setup_token.as_ref() {
        login.hide_input(&data)?;
    }
    runtime_state
        .with_app_side_effect(|app| app.pty_mut().write_input(&request.login_id, &data))
        .await?;
    runtime_state.provider_login_process_store().input_sent(
        owner_user_id,
        &request.login_id,
        authorization_code,
        crate::session::unix_epoch_ms(),
    )?;
    Ok(LocalDaemonResponse::ProviderLoginInputSent {
        login_id: request.login_id,
        byte_count: data.len(),
    })
}

async fn cancel_codex_login(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    account_profile: &str,
    login_id: &str,
) -> Result<(), DaemonError> {
    let registry = runtime_state.provider_account_profile_registry().clone();
    let owner = owner_user_id.to_string();
    let profile_id = account_profile.to_string();
    let login_id = login_id.to_string();
    tokio::task::spawn_blocking(move || {
        let environment = registry.resolve_environment(&owner, "codex", &profile_id)?;
        let endpoint =
            crate::provider::ensure_codex_account_endpoint(&owner, &profile_id, environment)?;
        crate::provider::CodexClient::new("provider-login-cancel", endpoint)?
            .cancel_login(&login_id)
    })
    .await
    .map_err(|error| provider_auth_task_error("cancel Codex login", error))??;
    Ok(())
}

async fn cancel_running_login_record(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    record: &crate::runtime::state::ProviderLoginProcessRecord,
    ignore_codex_cancel_error: bool,
) -> Result<crate::local::ProviderLoginStatus, DaemonError> {
    if record.backend == crate::runtime::state::ProviderLoginProcessBackend::CodexAppServer {
        if let Err(error) = cancel_codex_login(
            runtime_state,
            owner_user_id,
            &record.account_profile,
            &record.login_id,
        )
        .await
        {
            if ignore_codex_cancel_error {
                crate::logging::warn_with_fields(
                    "daemon.account_profile",
                    "Ignoring Codex login cancel error while removing account profile",
                    serde_json::json!({
                        "account_profile": record.account_profile,
                        "login_id": record.login_id,
                        "error": error.to_string(),
                    }),
                );
            } else {
                return Err(error);
            }
        }
    } else {
        let _ = runtime_state
            .retry_process_retirement({
                let login_id = record.login_id.clone();
                move |app| app.pty_mut().remove_process(&login_id)
            })
            .await?;
    }
    runtime_state.provider_login_process_store().set_state(
        owner_user_id,
        &record.login_id,
        ProviderLoginProcessState::Cancelled,
        crate::session::unix_epoch_ms(),
    )
}

pub(crate) async fn cancel_running_provider_logins_for_profile(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Result<(), DaemonError> {
    let login_ids = runtime_state
        .provider_login_process_store()
        .running_login_ids_for_profile(owner_user_id, provider, profile_id);
    for login_id in login_ids {
        let Ok((_serial, record)) =
            serialized_login_record(runtime_state, owner_user_id, &login_id).await
        else {
            continue;
        };
        if record.state != ProviderLoginProcessState::Running {
            continue;
        }
        cancel_running_login_record(runtime_state, owner_user_id, &record, true).await?;
    }
    Ok(())
}

pub(crate) async fn execute_cancel_provider_login_request(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    request: CancelProviderLoginRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let (_serial, record) =
        serialized_login_record(runtime_state, owner_user_id, &request.login_id).await?;
    if record.state != ProviderLoginProcessState::Running {
        if record.state == ProviderLoginProcessState::Cancelled {
            return Ok(LocalDaemonResponse::ProviderLoginCancelled {
                login: record.status(),
            });
        }
        return Err(provider_login_error(
            "provider authentication workflow is not running",
        ));
    }
    let login = cancel_running_login_record(runtime_state, owner_user_id, &record, false).await?;
    Ok(LocalDaemonResponse::ProviderLoginCancelled { login })
}

pub(crate) async fn execute_start_provider_login_request(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    request: StartProviderLoginRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    execute_start_provider_login_with_overwrite(runtime_state, owner_user_id, request, true)
        .await
        .map(|started| started.response)
}

pub(super) async fn execute_start_provider_login_with_overwrite(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    mut request: StartProviderLoginRequest,
    overwrite: bool,
) -> Result<ProviderAuthStart, DaemonError> {
    if crate::provider::canonical_provider_family(&request.provider) == Some("claude") {
        request.account_profile = runtime_state
            .provider_account_profile_registry()
            .credential_source_profile_id(owner_user_id, "claude", &request.account_profile)?;
    }
    if crate::provider::canonical_provider_family(&request.provider) == Some("claude")
        && request.method.is_none()
    {
        request.method = Some(CLAUDE_SETUP_TOKEN_METHOD.into());
    }
    crate::account_profile::validate_provider_enrollment_method(
        &request.provider,
        request.method.as_deref(),
    )?;
    if crate::provider::canonical_provider_family(&request.provider) != Some("codex") {
        return start_terminal_provider_auth(
            runtime_state,
            owner_user_id,
            request.provider,
            request.account_profile,
            crate::runtime::state::ProviderAuthProcessOperation::Login,
            request.method,
            overwrite,
        )
        .await;
    }
    let registry = runtime_state.provider_account_profile_registry().clone();
    let _start_serial = runtime_state
        .provider_login_process_store()
        .serialize_start()
        .await;
    let profile = registry.get(owner_user_id, "codex", &request.account_profile)?;
    let cleanup_profile_on_duplicate = profile_eligible_for_duplicate_cleanup(&profile);
    if let Some(login) = runtime_state
        .provider_login_process_store()
        .running_start_for_profile(owner_user_id, "codex", &profile.profile_id)
    {
        return Ok(ProviderAuthStart {
            response: LocalDaemonResponse::ProviderLoginStarted { login },
            new_process: false,
        });
    }
    let owner = owner_user_id.to_string();
    let session = tokio::task::spawn_blocking(move || {
        if registry.discard_shared_login(&owner, "codex", &profile.profile_id)? {
            crate::provider::invalidate_codex_account_endpoint(&owner, &profile.profile_id);
        }
        let environment = registry.resolve_environment(&owner, "codex", &profile.profile_id)?;
        let endpoint = crate::provider::ensure_codex_account_endpoint(
            &owner,
            &profile.profile_id,
            environment,
        )?;
        let helper = crate::provider::retain_codex_account_login(&owner, &profile.profile_id)?;
        crate::provider::CodexClient::new("provider-login", endpoint)?
            .start_device_login(&profile.profile_id, helper)
    })
    .await
    .map_err(|error| provider_auth_task_error("start provider login", error))??;
    let response = LocalDaemonResponse::ProviderLoginStarted {
        login: session.start.clone(),
    };
    let session = std::sync::Arc::new(std::sync::Mutex::new(session));
    if let LocalDaemonResponse::ProviderLoginStarted { login } = &response {
        if let Some(login_id) = login.login_id.as_deref() {
            let now_ms = crate::session::unix_epoch_ms();
            runtime_state.provider_login_process_store().insert(
                crate::runtime::state::ProviderLoginProcessRecord {
                    owner_user_id: owner_user_id.to_string(),
                    kernel_id: runtime_state.provider_login_kernel_id(),
                    provider: "codex".to_string(),
                    account_profile: login.account_profile.clone(),
                    credential_scope: login.account_profile.clone(),
                    login_id: login_id.to_string(),
                    start: login.clone(),
                    state: ProviderLoginProcessState::Running,
                    backend: crate::runtime::state::ProviderLoginProcessBackend::CodexAppServer,
                    operation: crate::runtime::state::ProviderAuthProcessOperation::Login,
                    login_method: Some("device_code".to_string()),
                    cleanup_profile_on_duplicate,
                    opencode_console_before: None,
                    opencode_services_before: None,
                    opencode_companion_synced: false,
                    setup_token: None,
                    vault_origin: None,
                    typed_secret: None,
                    codex_device_login: Some(session),
                    serial: std::sync::Arc::new(tokio::sync::Mutex::new(())),
                    code_submitted: false,
                    message: None,
                    output: Vec::new(),
                    started_at_ms: now_ms,
                    updated_at_ms: now_ms,
                },
            )?;
            spawn_provider_login_monitor(runtime_state, owner_user_id, login_id);
        }
    }
    Ok(ProviderAuthStart {
        response,
        new_process: true,
    })
}

fn spawn_provider_login_monitor(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    login_id: &str,
) {
    let runtime_state = runtime_state.clone();
    let owner_user_id = owner_user_id.to_string();
    let login_id = login_id.to_string();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(PROVIDER_LOGIN_MONITOR_INTERVAL).await;
            let record = match runtime_state
                .provider_login_process_store()
                .record_for_owner(&owner_user_id, &login_id)
            {
                Ok(record) if record.state == ProviderLoginProcessState::Running => record,
                Ok(_) | Err(_) => break,
            };
            match execute_get_provider_login_status_request(
                &runtime_state,
                &owner_user_id,
                GetProviderLoginStatusRequest {
                    login_id: login_id.clone(),
                },
            )
            .await
            {
                Ok(LocalDaemonResponse::ProviderLoginStatus { login })
                    if login.state != ProviderLoginProcessState::Running =>
                {
                    break;
                }
                Ok(_) => {}
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "provider.account",
                        "provider login background reconciliation failed",
                        serde_json::json!({
                            "provider": record.provider,
                            "account_profile": record.account_profile,
                            "login_id": login_id.as_str(),
                            "error": error.to_string(),
                        }),
                    );
                }
            }
        }
    });
}

pub(crate) async fn execute_logout_provider_request(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    request: LogoutProviderRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let owner_user_id = runtime_state.provider_account_authority_owner_user_id(owner_user_id);
    let registry = runtime_state.provider_account_profile_registry().clone();
    crate::runtime::provider_account_control::ensure_profile_idle(
        runtime_state,
        &registry,
        &owner_user_id,
        &request.provider,
        &request.account_profile,
    )?;
    if crate::provider::canonical_provider_family(&request.provider) == Some("opencode") {
        return start_terminal_provider_auth(
            runtime_state,
            &owner_user_id,
            request.provider,
            request.account_profile,
            crate::runtime::state::ProviderAuthProcessOperation::Logout,
            None,
            true,
        )
        .await
        .map(|started| started.response);
    }
    let _start_serial = runtime_state
        .provider_login_process_store()
        .serialize_start()
        .await;
    let profile = registry.get(&owner_user_id, &request.provider, &request.account_profile)?;
    if runtime_state
        .provider_login_process_store()
        .running_start_for_profile(&owner_user_id, &profile.provider, &profile.profile_id)
        .is_some()
    {
        return Err(provider_login_error(
            "Finish or cancel the running sign-in before signing out.",
        ));
    }
    let config = runtime_state.config_snapshot().await;
    let response = tokio::task::spawn_blocking(move || {
        let request = if profile.provider == "codex" {
            LogoutProviderRequest {
                account_profile: profile.profile_id.clone(),
                ..request
            }
        } else {
            request
        };
        let copy_logout_gate = registry.copy_logout_gate(
            &owner_user_id,
            &profile.provider,
            &profile.profile_id,
            crate::account_profile::CopyLogoutRole::Logout,
        )?;
        let _copy_logout_guard = copy_logout_gate
            .as_ref()
            .map(|gate| gate.lock(&registry))
            .transpose()?;
        let local_only = !request.end_everywhere
            && registry.discard_shared_login(
                &owner_user_id,
                &profile.provider,
                &profile.profile_id,
            )?;
        #[cfg(test)]
        if let Some(gate) = &copy_logout_gate {
            gate.phase_for_test(crate::account_profile::CopyLogoutPhase::LogoutChoice);
        }
        let response = if local_only {
            if profile.provider == "codex" {
                crate::provider::invalidate_codex_account_endpoint(
                    &owner_user_id,
                    &profile.profile_id,
                );
            }
            if profile.provider == "claude"
                && crate::provider::provider_account_credential_uses_vault(
                    &owner_user_id,
                    &profile.provider,
                    &profile.profile_id,
                )?
            {
                crate::provider::remove_provider_account_credential(
                    &config,
                    &owner_user_id,
                    &profile.provider,
                    &profile.profile_id,
                )?;
            }
            LocalDaemonResponse::ProviderLoggedOut {
                provider: profile.provider.clone(),
                account_profile: profile.profile_id.clone(),
                local_only: true,
            }
        } else {
            logout_provider_response(&registry, &owner_user_id, request)?
        };
        registry.mark_logged_out(&owner_user_id, &profile.provider, &profile.profile_id)?;
        Ok(response)
    })
    .await
    .map_err(|error| provider_auth_task_error("logout provider", error))??;
    runtime_state
        .with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
        .await;
    Ok(response)
}

/// Serialize draining, writes, cancellation, and retry for every login backend.
pub(super) async fn serialized_login_record(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    login_id: &str,
) -> Result<
    (
        tokio::sync::OwnedMutexGuard<()>,
        crate::runtime::state::ProviderLoginProcessRecord,
    ),
    DaemonError,
> {
    let store = runtime_state.provider_login_process_store();
    let record = store.record_for_owner(owner_user_id, login_id)?;
    let guard = std::sync::Arc::clone(&record.serial).lock_owned().await;
    Ok((guard, store.record_for_owner(owner_user_id, login_id)?))
}

fn provider_auth_task_error(operation: &'static str, error: tokio::task::JoinError) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: error.to_string(),
    }
}

pub(super) fn provider_auth_credential_scope(
    provider: &str,
    account_profile: &str,
    claude_config_dir: Option<&str>,
) -> String {
    if provider == "claude" {
        return claude_config_dir
            .map(|path| format!("claude-config:{path}"))
            .unwrap_or_else(|| "claude-ambient".to_string());
    }
    account_profile.to_string()
}

pub(super) fn provider_login_error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "provider login",
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        opencode_logout_removed_service, provider_auth_credential_scope,
        provider_auth_process_succeeded, provider_auth_refresh_failure_message,
        refresh_provider_account_family_after_login, should_mark_provider_profile_logged_out,
        terminal_provider_auth_args,
    };
    use crate::account_profile::{ProviderAccountAuthState, ProviderAccountProfileRegistry};
    use rand::Rng as _;

    fn fixture() -> (std::path::PathBuf, ProviderAccountProfileRegistry) {
        let root = std::env::temp_dir().join(format!(
            "chariox-provider-login-refresh-test-{}-{}",
            std::process::id(),
            rand::thread_rng().gen::<u64>(),
        ));
        std::fs::create_dir_all(&root).expect("fixture root should create");
        let registry = ProviderAccountProfileRegistry::open(root.join("accounts.json"))
            .expect("registry should open");
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .expect("defaults should migrate");
        (root, registry)
    }

    #[test]
    fn opencode_login_methods_skip_both_native_menus() {
        use crate::runtime::state::ProviderAuthProcessOperation;

        assert_eq!(
            terminal_provider_auth_args(
                "opencode",
                ProviderAuthProcessOperation::Login,
                Some("opencode_go_api_key"),
            ),
            [
                "auth",
                "login",
                "--provider",
                "opencode-go",
                "--method",
                "API key"
            ]
        );
        assert_eq!(
            terminal_provider_auth_args(
                "opencode",
                ProviderAuthProcessOperation::Login,
                Some("opencode_zen_api_key"),
            ),
            [
                "auth",
                "login",
                "--provider",
                "opencode",
                "--method",
                "API key"
            ]
        );
    }

    #[test]
    fn claude_setup_token_method_runs_the_provider_setup_token_command() {
        use crate::runtime::state::ProviderAuthProcessOperation;

        assert_eq!(
            terminal_provider_auth_args(
                "claude",
                ProviderAuthProcessOperation::Login,
                Some(super::CLAUDE_SETUP_TOKEN_METHOD),
            ),
            ["setup-token"]
        );
        assert_eq!(
            terminal_provider_auth_args("claude", ProviderAuthProcessOperation::Login, None),
            ["setup-token"]
        );
    }

    #[test]
    fn login_completion_refreshes_siblings_and_rejects_a_duplicate_identity() {
        let (root, registry) = fixture();
        let default = registry
            .list("owner-a", Some("claude"))
            .expect("default profile should list")
            .into_iter()
            .find(|profile| profile.is_default)
            .expect("default profile should exist");
        let secondary = registry
            .create_managed("owner-a", "claude", "Claude secondary")
            .expect("secondary profile should create");
        let initial = registry
            .update_observation(
                "owner-a",
                "claude",
                &secondary.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("same@example.test".to_string()),
                Some("pro".to_string()),
                None,
                None,
            )
            .expect("secondary login should initially authenticate");

        let mut refreshed_profiles = Vec::new();
        let result = refresh_provider_account_family_after_login(
            &registry,
            "owner-a",
            "claude",
            &secondary.profile_id,
            initial,
            |profile_id| {
                refreshed_profiles.push(profile_id.to_string());
                registry.update_observation(
                    "owner-a",
                    "claude",
                    profile_id,
                    ProviderAccountAuthState::Authenticated,
                    Some("same@example.test".to_string()),
                    Some("pro".to_string()),
                    None,
                    None,
                )
            },
        );

        // The default wins the identity, so its automatic label follows the email.
        let error = result.expect_err("duplicate login should be rejected");
        assert!(
            matches!(
                error,
                crate::error::DaemonError::DuplicateProviderAccount {
                    ref provider,
                    ref existing_label,
                } if provider == "claude" && existing_label == "same"
            ),
            "expected DuplicateProviderAccount naming same, got: {error}"
        );
        assert!(error.to_string().contains("already signed in as same"));
        assert_eq!(
            registry
                .get("owner-a", "claude", &default.profile_id)
                .expect("default profile should remain")
                .auth_state,
            ProviderAccountAuthState::Authenticated,
        );
        assert_eq!(
            registry
                .get("owner-a", "claude", &secondary.profile_id)
                .expect("secondary profile should remain")
                .auth_state,
            ProviderAccountAuthState::Error,
        );
        assert_eq!(
            refreshed_profiles,
            vec![default.profile_id, secondary.profile_id.clone()],
            "the completed profile should only refresh again to surface its collision",
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn login_completion_keeps_distinct_sibling_identities_authenticated() {
        let (root, registry) = fixture();
        let default = registry
            .list("owner-a", Some("codex"))
            .expect("default profile should list")
            .into_iter()
            .find(|profile| profile.is_default)
            .expect("default profile should exist");
        let secondary = registry
            .create_managed("owner-a", "codex", "Codex secondary")
            .expect("secondary profile should create");
        let initial = registry
            .update_observation(
                "owner-a",
                "codex",
                &secondary.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some(format!("{}@example.test", secondary.profile_id)),
                None,
                None,
                None,
            )
            .expect("secondary login should initially authenticate");

        let mut refreshed_profiles = Vec::new();
        let result = refresh_provider_account_family_after_login(
            &registry,
            "owner-a",
            "codex",
            &secondary.profile_id,
            initial,
            |profile_id| {
                refreshed_profiles.push(profile_id.to_string());
                registry.update_observation(
                    "owner-a",
                    "codex",
                    profile_id,
                    ProviderAccountAuthState::Authenticated,
                    Some(format!("{profile_id}@example.test")),
                    None,
                    None,
                    None,
                )
            },
        )
        .expect("distinct account should authenticate");

        assert_eq!(result.profile_id, secondary.profile_id);
        assert_eq!(result.auth_state, ProviderAccountAuthState::Authenticated);
        assert_eq!(
            registry
                .get("owner-a", "codex", &default.profile_id)
                .expect("default profile should remain")
                .auth_state,
            ProviderAccountAuthState::Authenticated,
        );
        assert_eq!(
            refreshed_profiles,
            vec![default.profile_id],
            "a distinct completed profile must not be refreshed a second time",
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn completed_logout_survives_a_transient_post_logout_refresh_failure() {
        use crate::runtime::state::ProviderAuthProcessOperation;

        assert!(provider_auth_process_succeeded(
            ProviderAuthProcessOperation::Logout,
            false,
            true,
            false,
        ));
        assert!(!provider_auth_process_succeeded(
            ProviderAuthProcessOperation::Login,
            false,
            true,
            false,
        ));
        let message = provider_auth_refresh_failure_message(
            ProviderAuthProcessOperation::Logout,
            &super::provider_login_error("status probe unavailable"),
        );
        assert!(message
            .starts_with("Provider logout completed; verification is temporarily unavailable:"));
        assert!(!message.contains("validation failed"));
    }

    #[test]
    fn opencode_logout_of_one_of_two_services_succeeds_while_the_other_remains_signed_in() {
        use crate::runtime::state::ProviderAuthProcessOperation;

        let (root, registry) = fixture();
        let default = registry
            .list("owner-a", Some("opencode"))
            .expect("default opencode profile should list")
            .into_iter()
            .find(|profile| profile.is_default)
            .expect("default opencode profile should exist");
        let environment = registry
            .resolve_environment("owner-a", "opencode", &default.profile_id)
            .expect("opencode environment should resolve");
        let auth_path =
            std::path::Path::new(&environment["XDG_DATA_HOME"]).join("opencode/auth.json");
        std::fs::create_dir_all(auth_path.parent().expect("auth parent should exist"))
            .expect("auth dir should create");
        std::fs::write(
            &auth_path,
            br#"{"groq":{"type":"api","key":"gsk-test-groq-1"},"mistral":{"type":"api","key":"msk-test-mistral-2"}}"#,
        )
        .expect("two-service auth.json should write");

        let before = crate::local::provider_requests::opencode_service_snapshot(&environment);
        assert_eq!(
            before.auth_json_ids,
            std::collections::BTreeSet::from(["groq".to_string(), "mistral".to_string()])
        );

        // If neither service is removed (e.g. user cancelled), logout must still fail while authenticated.
        let removed_none = opencode_logout_removed_service(
            ProviderAuthProcessOperation::Logout,
            "opencode",
            Some(&before),
            Some(&environment),
            &default,
        );
        assert!(!removed_none);
        assert!(!provider_auth_process_succeeded(
            ProviderAuthProcessOperation::Logout,
            true,
            false,
            removed_none,
        ));

        // OpenCode removes Groq and leaves Mistral signed in.
        std::fs::write(
            &auth_path,
            br#"{"mistral":{"type":"api","key":"msk-test-mistral-2"}}"#,
        )
        .expect("one-service auth.json should write");

        let removed_groq = opencode_logout_removed_service(
            ProviderAuthProcessOperation::Logout,
            "opencode",
            Some(&before),
            Some(&environment),
            &default,
        );
        assert!(removed_groq);
        assert!(provider_auth_process_succeeded(
            ProviderAuthProcessOperation::Logout,
            true,
            false,
            removed_groq,
        ));

        // OpenCode 2 CLI database path: auth.json may stay unchanged while `opencode auth list`
        // drops the signed-out entry (including removing one of two credentials on the same service).
        let cli_before = crate::local::provider_requests::OpenCodeServiceSnapshot {
            auth_json_ids: std::collections::BTreeSet::from([
                "groq".to_string(),
                "mistral".to_string(),
            ]),
            cli_entries: Some(
                crate::local::provider_requests::parse_opencode_auth_list_entries(
                    "Groq     API key                     stored\nMistral  API key                     stored\n",
                ),
            ),
        };
        let cli_after_removed = crate::local::provider_requests::OpenCodeServiceSnapshot {
            auth_json_ids: cli_before.auth_json_ids.clone(),
            cli_entries: Some(
                crate::local::provider_requests::parse_opencode_auth_list_entries(
                    "Mistral  API key                     stored\n",
                ),
            ),
        };
        let cli_after_unchanged = cli_before.clone();
        let cli_after_error = crate::local::provider_requests::OpenCodeServiceSnapshot {
            auth_json_ids: cli_before.auth_json_ids.clone(),
            cli_entries: None,
        };
        assert!(cli_before.removed_compared_to(&cli_after_removed));
        assert!(!cli_before.removed_compared_to(&cli_after_unchanged));
        assert!(!cli_before.removed_compared_to(&cli_after_error));

        // Partial logout that leaves a configured service in Unknown/Error state must not wipe
        // the profile with mark_logged_out; full logout with no remaining services still marks logged out.
        assert!(!should_mark_provider_profile_logged_out(
            true,
            ProviderAuthProcessOperation::Logout,
            false,
            true,
        ));
        assert!(should_mark_provider_profile_logged_out(
            true,
            ProviderAuthProcessOperation::Logout,
            false,
            false,
        ));
        assert!(!should_mark_provider_profile_logged_out(
            true,
            ProviderAuthProcessOperation::Logout,
            true,
            true,
        ));

        // `opencode auth list` Environment section entries must be excluded from stored credentials.
        let env_only = crate::local::provider_requests::parse_opencode_auth_list_entries(
            "┌  Credentials ~/.local/share/opencode/auth.json\n│\n└  0 credentials\n\n┌  Environment\n│\n●  OpenAI OPENAI_API_KEY\n│\n└  1 environment variable\n",
        );
        assert!(
            env_only.is_empty(),
            "Environment section must be ignored: {env_only:?}"
        );
        let cred_plus_env = crate::local::provider_requests::parse_opencode_auth_list_entries(
            "┌  Credentials ~/.local/share/opencode/auth.json\n│\n●  OpenCode api\n│\n└  1 credential\n\n┌  Environment\n│\n●  OpenAI OPENAI_API_KEY\n│\n└  1 environment variable\n",
        );
        assert_eq!(cred_plus_env, vec!["opencode api".to_string()]);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn claude_auth_scope_distinguishes_ambient_and_explicit_config_dirs() {
        assert_eq!(
            provider_auth_credential_scope("claude", "default", None),
            "claude-ambient"
        );
        assert_eq!(
            provider_auth_credential_scope("claude", "work", Some("/profiles/work")),
            "claude-config:/profiles/work"
        );
        assert_eq!(
            provider_auth_credential_scope("claude", "personal", Some("/profiles/personal")),
            "claude-config:/profiles/personal"
        );
    }

    #[test]
    fn non_claude_auth_scope_is_the_account_profile() {
        assert_eq!(
            provider_auth_credential_scope("opencode", "work", None),
            "work"
        );
    }
}
