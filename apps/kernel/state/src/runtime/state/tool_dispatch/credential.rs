// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::Arc;

use chariox_relay::protocol::ClientTarget;

use crate::error::DaemonError;
use crate::runtime::state::{KernelRuntimeState, PendingInteractionResolution};
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

pub mod credential_support;
use credential_support::*;

impl KernelRuntimeState {
    pub async fn dispatch_credential_runtime_tool_call(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let user_config = self.owned.config_projection.snapshot().user_config;
        let credentials = crate::credential::load_user_credentials()?;
        let service = crate::secret::RuntimeSecretService::with_vault_config(
            credentials,
            &user_config.credential_vault,
        )?;
        match tool_name {
            crate::transport::runtime_tools::HTTP_REQUEST_TOOL => {
                let args =
                    serde_json::from_value::<crate::transport::runtime_tools::HttpRequestArgs>(
                        arguments,
                    )
                    .map_err(|_| DaemonError::LocalTransport {
                        operation: "http_request",
                        message: "invalid HTTP request arguments".into(),
                    })?;
                let agent_id = provider_run.agent_instance_id().ok_or_else(|| {
                    DaemonError::LocalTransport {
                        operation: "http_request",
                        message: "an agent-scoped run is required".into(),
                    }
                })?;
                let signer = self
                    .web_bot_auth_signer(provider_run.session_id(), agent_id)
                    .await?;
                let response = tokio::task::spawn_blocking(move || {
                    crate::secret::RuntimeSecretService::prepare_plain_http_request(args)?
                        .with_web_bot_auth(signer.as_deref())?
                        .execute()
                })
                .await
                .map_err(|_| DaemonError::LocalTransport {
                    operation: "http_request",
                    message: "HTTP request task failed".into(),
                })??;
                Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::to_value(response).map_err(|_| {
                        DaemonError::LocalTransport {
                            operation: "http_request",
                            message: "HTTP response encoding failed".into(),
                        }
                    })?,
                })
            }
            crate::transport::runtime_tools::LIST_CREDENTIAL_HANDLES_TOOL => {
                Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "credentials": service.list_handles()
                    }),
                })
            }
            crate::transport::runtime_tools::REQUEST_CREDENTIAL_SECRET_TOOL => {
                self.ensure_agent_can_manage_user_vault(provider_run)?;
                if let Some(agent_id) = provider_run.agent_instance_id() {
                    self.require_owners_consent_of_agent(agent_id)
                        .map_err(crate::runtime::state::vault_owner_gate::vault_change_refusal)?;
                }
                let mut vault_unlock = self
                    .ensure_vault_unlocked_for_provider_run(
                        provider_run,
                        "runtime_tool_request_credential_secret",
                    )
                    .await?;
                let args = serde_json::from_value::<
                    crate::transport::runtime_tools::RequestCredentialSecretArgs,
                >(arguments)
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "runtime_tool_request_credential_secret",
                    message: format!("invalid tool arguments: {error}"),
                })?;
                let (credential, custom_choice) = prepare_secret_card_credential_and_choice(
                    stamp_runtime_credential_metadata(
                        credential_from_runtime_input(args.credential)?,
                        provider_run,
                    ),
                    &args.prompt,
                )?;

                let vault_key = match &credential.source {
                    crate::config::UserCredentialSourceConfig::Vault { key } => key.clone(),
                    crate::config::UserCredentialSourceConfig::Env { .. }
                    | crate::config::UserCredentialSourceConfig::File { .. } => {
                        return Err(DaemonError::LocalTransport {
                            operation: "runtime_tool_request_credential_secret",
                            message: "runtime-created credentials must use a vault source"
                                .to_string(),
                        });
                    }
                };
                if let Some(max_length) = args.prompt.max_length {
                    let effective_min = if args.prompt.username.is_some() {
                        1
                    } else {
                        args.prompt.min_length.unwrap_or(1)
                    };
                    if max_length < effective_min {
                        return Err(DaemonError::LocalTransport {
                            operation: "runtime_tool_request_credential_secret",
                            message:
                                "prompt max_length must be greater than or equal to min_length"
                                    .to_string(),
                        });
                    }
                }
                let agent_id = provider_run
                    .agent_instance_id()
                    .ok_or_else(|| DaemonError::LocalTransport {
                        operation: "runtime_tool_request_credential_secret",
                        message: "provider run is not bound to an agent".to_string(),
                    })?
                    .to_owned();
                let secret_request = crate::session::RuntimeInteractionSecretRequest {
                    credential: credential.clone(),
                    overwrite: args.overwrite,
                };
                let build_interaction = |id: String, kernel_stores: bool| {
                    let card = crate::session::RuntimeInteraction::new(
                        id,
                        agent_id.as_str(),
                        crate::session::RuntimeInteractionKind::Choice,
                        crate::session::RuntimeInteractionLevel::Critical,
                        args.prompt.title.clone(),
                        args.prompt.message.clone(),
                        vec![crate::session::RuntimeInteractionChoice::new(
                            "cancel",
                            "Cancel",
                            "cancel",
                            Some(crate::session::RuntimeInteractionChoiceStyle::Danger),
                        )],
                        Some(custom_choice.clone()),
                        args.prompt.timeout_sec,
                        Some("cancel".to_string()),
                    );
                    // Only the card of a running turn is stored by the kernel when answered; the
                    // blocking form below stores once, in its own consumer.
                    if kernel_stores {
                        card.with_secret_request(secret_request.clone())
                    } else {
                        card
                    }
                };
                // Row 539: inside a running turn the ask returns its ids at once and the answer wakes
                // the agent; a retry for the same entry or Vault key joins the card that is already open.
                if let Ok(task) = self.asking_task_for_turn(provider_run.session_id(), &agent_id) {
                    return self
                        .raise_secret_card(
                            &task,
                            provider_run.session_id(),
                            &agent_id,
                            &credential.id,
                            &vault_key,
                            |id| build_interaction(id, true),
                        )
                        .await;
                }
                if let Some(existing_id) = self.open_secret_card_for_need(
                    provider_run.session_id(),
                    &agent_id,
                    &credential.id,
                    &vault_key,
                ) {
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: true,
                        payload: serde_json::json!({
                            "interaction_id": existing_id,
                            "credential_id": credential.id,
                            "status": "pending",
                            "deduplicated": true,
                        }),
                    });
                }
                let base = secret_card_base(provider_run.session_id(), &agent_id, &vault_key);
                let interaction = build_interaction(
                    format!(
                        "credential-secret-{base}-{}",
                        crate::session::unix_epoch_ms()
                    ),
                    false,
                );
                let interaction =
                    interaction.with_native_origin(self.owned.capture_native_interaction_origin(
                        provider_run.session_id(),
                        provider_run.agent_instance_id().unwrap_or(""),
                        provider_run.id(),
                    ));
                let interaction = interaction.with_card_type("credential_secret_capture");
                let interaction_id = interaction.id().to_string();
                let session_id = provider_run.session_id().to_string();
                let timeout_sec = interaction.timeout_sec();
                let remote_target = if let Some(origin) = interaction.native_origin() {
                    self.remote_native_interaction_context(
                        provider_run.session_id(),
                        provider_run.agent_instance_id().unwrap_or(""),
                        origin,
                    )
                    .await?
                    .map(|(_, daemon, context)| (daemon, context))
                } else {
                    None
                };
                let resolution = if let Some((target_daemon_id, context)) = remote_target {
                    let config = self.owned.config_projection.snapshot();
                    let response = self
                        .owned
                        .relay_peer_client
                        .send_peer_request(
                            crate::transport::relay_ports::PeerRelayRoute::TemporaryOnly,
                            &config,
                            ClientTarget {
                                daemon_id: Some(target_daemon_id.clone()),
                                daemon_alias: None,
                            },
                            RelayPeerRequest::ForwardNativeTurnInteraction {
                                context: context.clone(),
                                interaction: interaction.clone(),
                            },
                            crate::transport::relay_ports::PeerRequestTimeout::ConfigDefault,
                            None,
                        )
                        .await?;
                    match response {
                        RelayPeerResponse::NativeInteractionResolved { resolution } => resolution,
                        other => {
                            return Err(DaemonError::LocalTransport {
                                operation: "runtime_tool_request_credential_secret",
                                message: format!(
                                    "unexpected relay response for remote credential secret interaction: {other:?}"
                                ),
                            });
                        }
                    }
                } else {
                    let (waiting_reg, handed_over) =
                        super::super::WaitingToolCallRegistration::capture(
                            super::super::WaitingToolCallKind::BlockingSecret {
                                credential: Box::new(credential.clone()),
                                overwrite: args.overwrite,
                            },
                            "credential_secret_capture",
                            timeout_sec,
                        );
                    vault_unlock.disarm_when(Arc::clone(&handed_over));
                    let resolution_rx = self
                        .create_runtime_interaction_with_handover(
                            crate::runtime::state::InteractionSurface::named(
                                "credential_secret_capture",
                            ),
                            &session_id,
                            interaction,
                            waiting_reg,
                        )
                        .await?;
                    if let Some(timeout_sec) = timeout_sec {
                        let state = self.clone();
                        let timeout_session_id = session_id.clone();
                        let timeout_interaction_id = interaction_id.clone();
                        let timeout_handed_over = Arc::clone(&handed_over);
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_secs(timeout_sec)).await;
                            if timeout_handed_over.load(std::sync::atomic::Ordering::SeqCst) {
                                return;
                            }
                            let _ = state
                                .timeout_runtime_interaction(
                                    &timeout_session_id,
                                    &timeout_interaction_id,
                                )
                                .await;
                        });
                    }
                    let resolution = match resolution_rx.await {
                        Ok(resolution) => resolution,
                        Err(_) if handed_over.load(std::sync::atomic::Ordering::SeqCst) => {
                            return std::future::pending().await;
                        }
                        Err(_)
                            if self
                                .owned
                                .kernel_stopping
                                .load(std::sync::atomic::Ordering::SeqCst) =>
                        {
                            PendingInteractionResolution {
                                status: super::super::runtime_interaction_owned_state::RESTART_INTERRUPTED_STATUS,
                                choice_id: None,
                                reply: Some(
                                    super::super::runtime_interaction_owned_state::RESTART_INTERRUPTED_MESSAGE
                                        .into(),
                                ),
                                withdrawn: false,
                                files: Vec::new(),
                                site_login: false,
                            }
                        }
                        Err(error) => {
                            return Err(DaemonError::LocalTransport {
                                operation: "runtime_tool_request_credential_secret",
                                message: format!(
                                    "credential secret interaction dropped before resolution: {error}"
                                ),
                            });
                        }
                    };
                    crate::provider::ProviderNativeInteractionResolution {
                        status: resolution.status.to_string(),
                        choice_id: resolution.choice_id,
                        reply: resolution.reply,
                        withdrawn: false,
                        files: Vec::new(),
                        site_login: resolution.site_login,
                    }
                };
                if resolution.status
                    == super::super::runtime_interaction_owned_state::RESTART_INTERRUPTED_STATUS
                {
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: true,
                        payload: serde_json::json!({
                            "credential_id": credential.id,
                            "status": super::super::runtime_interaction_owned_state::RESTART_INTERRUPTED_STATUS,
                            "message": resolution.reply.unwrap_or_else(|| {
                                super::super::runtime_interaction_owned_state::RESTART_INTERRUPTED_MESSAGE
                                    .to_string()
                            }),
                        }),
                    });
                }
                if resolution.is_timed_out() {
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: true,
                        payload: serde_json::json!({
                            "credential_id": credential.id,
                            "status": "timed_out",
                        }),
                    });
                }
                if resolution.explicit_choice() != Some("secret") {
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: true,
                        payload: serde_json::json!({
                            "credential_id": credential.id,
                            "status": if resolution.explicit_choice() == Some("cancel") {
                                "cancelled"
                            } else {
                                "timed_out"
                            },
                        }),
                    });
                }
                let secret = zeroize::Zeroizing::new(resolution.reply.ok_or_else(|| {
                    DaemonError::LocalTransport {
                        operation: "runtime_tool_request_credential_secret",
                        message: "credential secret interaction resolved without a secret"
                            .to_string(),
                    }
                })?);
                let mut credential = credential;
                if !resolution.site_login {
                    if let Some(binding) = credential
                        .metadata
                        .as_mut()
                        .and_then(|metadata| metadata.use_binding.as_mut())
                    {
                        if binding.value_kind == crate::config::VaultValueKind::SiteLogin {
                            binding.value_kind = crate::config::VaultValueKind::Secret;
                        }
                    }
                }
                let registry = crate::credential::CharioxCredentialRegistry::user()?;
                let result = self
                    .upsert_observed_vault_credential(
                        &service,
                        &registry,
                        credential,
                        secret.as_str(),
                        args.overwrite,
                    )
                    .await?;
                let mut payload = serde_json::json!({
                    "credential_id": result.credential_id,
                    "status": "stored",
                });
                if result.has_username {
                    payload["has_username"] = true.into();
                }
                Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload })
            }
            crate::transport::runtime_tools::HTTP_REQUEST_WITH_CREDENTIAL_TOOL => {
                let args = serde_json::from_value::<
                    crate::transport::runtime_tools::HttpRequestWithCredentialArgs,
                >(arguments)
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "runtime_tool_http_request_with_credential",
                    message: format!("invalid tool arguments: {error}"),
                })?;
                let (credential, _) =
                    match service.validate_http_request_target(&args.credential_id, &args.url) {
                        Ok(target) => target,
                        Err(error) => {
                            if service.credential(&args.credential_id).is_ok() {
                                self.record_vault_refusal(
                                    &args.credential_id,
                                    &service.http_vault_target(&args.credential_id, &args.url)?,
                                    provider_run.agent_instance_id().unwrap_or("agent"),
                                )?;
                            }
                            return Err(error);
                        }
                    };
                let vault_actor = if credential
                    .metadata
                    .as_ref()
                    .is_some_and(|m| m.use_binding.is_some())
                {
                    let token = provider_run.runtime_mcp_auth_token().ok_or_else(|| {
                        crate::runtime::kernel_access::error("Vault provider authentication ended")
                    })?;
                    let actor = self.vault_agent_context(token)?;
                    if actor.run.id() != provider_run.id() {
                        return Err(crate::runtime::kernel_access::error(
                            "the Vault operation's provider run changed",
                        ));
                    }
                    Some(actor)
                } else {
                    None
                };
                let _vault_unlock = self
                    .ensure_vault_unlocked_for_provider_run(
                        provider_run,
                        "runtime_tool_http_request_with_credential",
                    )
                    .await?;
                let approval = if vault_actor.is_some() {
                    Some(
                        self.authorize_vault_use(
                            provider_run.agent_instance_id().unwrap_or("agent"),
                            credential,
                            &service.http_vault_target(&args.credential_id, &args.url)?,
                            super::super::vault_use::VaultUseAsk {
                                agent_id: provider_run.agent_instance_id(),
                                session_id: Some(provider_run.session_id()),
                                ..Default::default()
                            },
                        )
                        .await?,
                    )
                } else {
                    None
                };
                if let Some(actor) = &vault_actor {
                    self.recheck_vault_agent(actor)?;
                }
                let service = self.home_runtime_secret_service()?;
                let service = match approval {
                    Some(approval) => service.with_vault_use_approval(approval),
                    None => service,
                };
                service.validate_http_request_target(&args.credential_id, &args.url)?;
                let attempt = service.begin_vault_use(
                    &args.credential_id,
                    &format!(
                        "Use attempted over HTTP by {}",
                        provider_run.agent_instance_id().unwrap_or("agent")
                    ),
                )?;
                let request = crate::secret::CredentialHttpRequest {
                    credential_id: args.credential_id,
                    method: args.method,
                    url: args.url,
                    headers: args.headers,
                    body_text: args.body_text,
                    body_json: args.body_json,
                    timeout_ms: args.timeout_ms,
                    max_response_bytes: args.max_response_bytes,
                };
                let agent_id = provider_run.agent_instance_id().ok_or_else(|| {
                    DaemonError::LocalTransport {
                        operation: "web_bot_auth",
                        message: "an agent-scoped run is required".into(),
                    }
                })?;
                let signer = self
                    .web_bot_auth_signer(provider_run.session_id(), agent_id)
                    .await?;
                let response = tokio::task::spawn_blocking(move || {
                    service
                        .prepare_http_request_with_credential(request)?
                        .with_web_bot_auth(signer.as_deref())?
                        .execute()
                })
                .await
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "runtime_tool_http_request_with_credential",
                    message: error.to_string(),
                })??;
                attempt.finish(&format!(
                    "Used over HTTP by {}",
                    provider_run.agent_instance_id().unwrap_or("agent")
                ))?;
                Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::to_value(response).map_err(|error| {
                        DaemonError::LocalTransport {
                            operation: "runtime_tool_http_request_with_credential",
                            message: error.to_string(),
                        }
                    })?,
                })
            }
            crate::transport::runtime_tools::SEND_SECRET_TO_TERMINAL_TOOL => {
                let args = serde_json::from_value::<
                    crate::transport::runtime_tools::SendSecretToTerminalArgs,
                >(arguments)
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "runtime_tool_send_secret_to_terminal",
                    message: format!("invalid tool arguments: {error}"),
                })?;
                service.validate_terminal_secret_input(&args.credential_id)?;
                let _vault_unlock = self
                    .ensure_vault_unlocked_for_provider_run(
                        provider_run,
                        "runtime_tool_send_secret_to_terminal",
                    )
                    .await?;
                let provider_run_id = provider_run.id().to_string();
                self.with_app_side_effect(|app| {
                    // Unlock can wait while the owner changes this handle's kind or scope.
                    let service = self.home_runtime_secret_service()?;
                    service.validate_terminal_secret_input(&args.credential_id)?;
                    let mut input = zeroize::Zeroizing::new(
                        service.terminal_secret_input(&args.credential_id)?,
                    );
                    if matches!(
                        service
                            .validate_terminal_secret_input(&args.credential_id)?
                            .injection,
                        crate::config::UserCredentialInjectionConfig::Totp(_)
                            | crate::config::UserCredentialInjectionConfig::BackupCodes
                    ) {
                        self.owned
                            .room_secret_observations
                            .register(provider_run.session_id(), &input)?;
                    }
                    if args.append_newline {
                        input.push('\n');
                    }
                    app.write_provider_pty_input_for_runtime(&provider_run_id, input.as_bytes())
                })
                .await?;
                Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "submitted": true,
                        "credential_id": args.credential_id,
                        "target": "current_provider_run",
                    }),
                })
            }
            crate::transport::runtime_tools::MANAGE_CREDENTIAL_VAULT_TOOL => {
                let args = serde_json::from_value::<
                    crate::transport::runtime_tools::ManageCredentialVaultArgs,
                >(arguments)
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "runtime_tool_manage_credential_vault",
                    message: format!("invalid tool arguments: {error}"),
                })?;
                let action = args.action.as_deref().unwrap_or("popup");
                if matches!(
                    action,
                    "lock" | "popup" | "extend" | "extend_60m" | "change_passphrase"
                ) {
                    self.ensure_agent_can_manage_user_vault(provider_run)?;
                }
                if action == "change_passphrase" {
                    if let Some(agent_id) = provider_run.agent_instance_id() {
                        self.require_owners_consent_of_agent(agent_id).map_err(
                            crate::runtime::state::vault_owner_gate::vault_change_refusal,
                        )?;
                    }
                }
                let user_config = self.owned.config_projection.snapshot().user_config;
                let vault_path = user_config.credential_vault.path.clone();
                match action {
                    "status" => {
                        let status = crate::secret::chariox_encrypted_vault_status(&vault_path)?;
                        Ok(crate::transport::runtime_tools::RuntimeToolResult {
                            ok: true,
                            payload: serde_json::json!({
                                "action": "status",
                                "status": status,
                            }),
                        })
                    }
                    "lock" => {
                        crate::secret::lock_chariox_encrypted_vault(&vault_path)?;
                        crate::secret::clear_vault_secret_process_cache()?;
                        let status = crate::secret::chariox_encrypted_vault_status(&vault_path)?;
                        Ok(crate::transport::runtime_tools::RuntimeToolResult {
                            ok: true,
                            payload: serde_json::json!({
                                "action": "locked",
                                "status": status,
                            }),
                        })
                    }
                    "popup" | "extend" | "extend_60m" | "change_passphrase" => {
                        let agent_id = provider_run.agent_instance_id().ok_or_else(|| {
                            DaemonError::LocalTransport {
                                operation: "runtime_tool_manage_credential_vault",
                                message: "provider run is not bound to an agent".to_string(),
                            }
                        })?;
                        let managed = self
                            .manage_credential_vault(provider_run.session_id(), agent_id, Some(action))
                            .await?;
                        Ok(crate::transport::runtime_tools::RuntimeToolResult {
                            ok: true,
                            payload: managed.tool_payload(),
                        })
                    }
                    other => Err(DaemonError::LocalTransport {
                        operation: "runtime_tool_manage_credential_vault",
                        message: format!(
                            "unsupported vault action `{other}`; expected status, extend, extend_60m, lock, or change_passphrase"
                        ),
                    }),
                }
            }
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL => {
                self.dispatch_popup_tool(provider_run, arguments).await
            }
            _ => Err(DaemonError::LocalTransport {
                operation: "dispatch_credential_runtime_tool_call",
                message: format!("unknown credential runtime tool `{tool_name}`"),
            }),
        }
    }

    pub async fn forwarded_credential_http_request(
        &self,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        service: crate::secret::RuntimeSecretService,
        request: crate::secret::CredentialHttpRequest,
    ) -> Result<crate::secret::CredentialHttpResponse, DaemonError> {
        let signer = self
            .web_bot_auth_signer(&context.home_session_id, &context.home_agent_id)
            .await?;
        let state = self.clone();
        let preparation_context = context.clone();
        let prepared = self
            .with_app_side_effect_blocking(move |_| {
                state.authorize_home_credential_context(&preparation_context)?;
                state.with_forwarded_binding_operation(|| {
                    service
                        .prepare_http_request_with_credential(request)?
                        .with_web_bot_auth(signer.as_deref())
                })
            })
            .await?;
        // Never hold the app, session, agent or prompt-owner lock over network I/O.
        let response = tokio::task::spawn_blocking(move || prepared.execute())
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "runtime_tool_http_request_with_credential",
                message: error.to_string(),
            })??;
        self.with_app_side_effect(|_| {
            self.authorize_home_credential_context(&context)?;
            self.with_forwarded_binding_operation(|| Ok(response))
        })
        .await
    }

    pub async fn dispatch_forwarded_home_credential_tool_call(
        &self,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        tool_name: String,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let agent = self.authorize_home_credential_context(&context)?;
        match tool_name.as_str() {
            crate::transport::runtime_tools::HTTP_REQUEST_TOOL => {
                let args = serde_json::from_value::<crate::transport::runtime_tools::HttpRequestArgs>(arguments)
                    .map_err(|_| DaemonError::LocalTransport { operation: "http_request", message: "invalid HTTP request arguments".into() })?;
                let signer = self.web_bot_auth_signer(&context.home_session_id, agent.id()).await?;
                self.authorize_home_credential_context(&context)?;
                let response = tokio::task::spawn_blocking(move || {
                    crate::secret::RuntimeSecretService::prepare_plain_http_request(args)?
                        .with_web_bot_auth(signer.as_deref())?.execute()
                }).await.map_err(|_| DaemonError::LocalTransport { operation: "http_request", message: "HTTP request task failed".into() })??;
                self.authorize_home_credential_context(&context)?;
                Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload: serde_json::to_value(response).map_err(|_| DaemonError::LocalTransport { operation: "http_request", message: "HTTP response encoding failed".into() })? })
            }
            crate::transport::runtime_tools::LIST_CREDENTIAL_HANDLES_TOOL => {
                let service = self.home_runtime_secret_service()?;
                Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "credentials": service.list_handles()
                    }),
                })
            }
            crate::transport::runtime_tools::REQUEST_CREDENTIAL_SECRET_TOOL => {
                let service = self.home_runtime_secret_service()?;
                self.dispatch_forwarded_home_request_credential_secret(
                    &context, &agent, service, arguments,
                )
                .await
            }
            crate::transport::runtime_tools::HTTP_REQUEST_WITH_CREDENTIAL_TOOL => {
                let args = serde_json::from_value::<
                    crate::transport::runtime_tools::HttpRequestWithCredentialArgs,
                >(arguments)
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "runtime_tool_http_request_with_credential",
                    message: format!("invalid tool arguments: {error}"),
                })?;
                // A refusal needs no Vault, so it comes before the unlock card.
                self.home_runtime_secret_service()?
                    .validate_http_request_target(&args.credential_id, &args.url)?;
                let _vault_unlock = self
                    .ensure_vault_unlocked_for_agent(
                        &context.home_session_id,
                        agent.id(),
                        "runtime_tool_http_request_with_credential",
                    )
                    .await?;
                self.authorize_home_credential_context(&context)?;
                let service = self.home_runtime_secret_service()?;
                let request = crate::secret::CredentialHttpRequest {
                    credential_id: args.credential_id,
                    method: args.method,
                    url: args.url,
                    headers: args.headers,
                    body_text: args.body_text,
                    body_json: args.body_json,
                    timeout_ms: args.timeout_ms,
                    max_response_bytes: args.max_response_bytes,
                };
                let response = self.forwarded_credential_http_request(context, service, request).await?;
                Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::to_value(response).map_err(|error| {
                        DaemonError::LocalTransport {
                            operation: "runtime_tool_http_request_with_credential",
                            message: error.to_string(),
                        }
                    })?,
                })
            }
            crate::transport::runtime_tools::SEND_SECRET_TO_TERMINAL_TOOL => {
                Err(DaemonError::LocalTransport {
                    operation: "home credential proxy",
                    message:
                        "send_secret_to_terminal must resolve the secret on home and inject on the worker"
                            .to_string(),
                })
            }
            crate::transport::runtime_tools::PASTE_SECRET_TO_COMPUTER_TOOL => {
                self.dispatch_forwarded_home_computer_secret_input_tool(
                    &context, &agent, arguments,
                )
                .await
            }
            crate::transport::runtime_tools::MANAGE_CREDENTIAL_VAULT_TOOL => {
                let args = serde_json::from_value::<
                    crate::transport::runtime_tools::ManageCredentialVaultArgs,
                >(arguments)
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "runtime_tool_manage_credential_vault",
                    message: format!("invalid tool arguments: {error}"),
                })?;
                let action = args.action.as_deref().unwrap_or("popup");
                if matches!(
                    action,
                    "lock" | "popup" | "extend" | "extend_60m" | "change_passphrase"
                ) {
                    self.ensure_agent_can_manage_user_vault_for_agent(
                        &context.home_session_id,
                        &agent,
                    )?;
                }
                if action == "change_passphrase" {
                    self.require_owners_consent_of_agent(agent.id())
                        .map_err(crate::runtime::state::vault_owner_gate::vault_change_refusal)?;
                }
                let user_config = self.owned.config_projection.snapshot().user_config;
                let vault_path = user_config.credential_vault.path.clone();
                match action {
                    "status" => {
                        let status = crate::secret::chariox_encrypted_vault_status(&vault_path)?;
                        Ok(crate::transport::runtime_tools::RuntimeToolResult {
                            ok: true,
                            payload: serde_json::json!({
                                "action": "status",
                                "status": status,
                            }),
                        })
                    }
                    "lock" => {
                        crate::secret::lock_chariox_encrypted_vault(&vault_path)?;
                        crate::secret::clear_vault_secret_process_cache()?;
                        let status = crate::secret::chariox_encrypted_vault_status(&vault_path)?;
                        Ok(crate::transport::runtime_tools::RuntimeToolResult {
                            ok: true,
                            payload: serde_json::json!({
                                "action": "locked",
                                "status": status,
                            }),
                        })
                    }
                    "popup" | "extend" | "extend_60m" | "change_passphrase" => {
                        let managed = self
                            .manage_credential_vault(&context.home_session_id, agent.id(), Some(action))
                            .await?;
                        Ok(crate::transport::runtime_tools::RuntimeToolResult {
                            ok: true,
                            payload: managed.tool_payload(),
                        })
                    }
                    other => Err(DaemonError::LocalTransport {
                        operation: "runtime_tool_manage_credential_vault",
                        message: format!(
                            "unsupported vault action `{other}`; expected status, extend, extend_60m, lock, or change_passphrase"
                        ),
                    }),
                }
            }
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL => Err(DaemonError::LocalTransport {
                operation: "home credential proxy",
                message: "request_popup is not a credential vault operation".to_string(),
            }),
            crate::runtime::state::vault_generate::VAULT_GENERATE
            | crate::runtime::state::vault_command::VAULT_REMOVE_CAPTURE
            | crate::runtime::state::vault_command::VAULT_COPY_FOR_USE
            | crate::runtime::state::vault_command::VAULT_USES => {
                self.dispatch_forwarded_home_vault_tool_call(context, tool_name, arguments)
                    .await
            }
            _ => Err(DaemonError::LocalTransport {
                operation: "home credential proxy",
                message: format!("unknown credential runtime tool `{tool_name}`"),
            }),
        }
    }

    pub async fn resolve_forwarded_home_credential_secret(
        &self,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        credential_id: String,
        injection: crate::transport::relay_peer::RemoteCredentialSecretInjection,
    ) -> Result<(String, String), DaemonError> {
        if let crate::transport::relay_peer::RemoteCredentialSecretInjection::Workspace { target } =
            &injection
        {
            return self
                .resolve_forwarded_home_workspace_secret(&context, credential_id, target)
                .await;
        }
        let agent = self.authorize_home_credential_context(&context)?;
        let service = self.home_runtime_secret_service()?;
        match &injection {
            crate::transport::relay_peer::RemoteCredentialSecretInjection::Browser {
                target_url,
            } => {
                service.validate_browser_secret_input_for_target_url(&credential_id, target_url)?
            }
            crate::transport::relay_peer::RemoteCredentialSecretInjection::BrowserUsername {
                target_url,
            } => service
                .validate_browser_username_input_for_target_url(&credential_id, target_url)?,
            crate::transport::relay_peer::RemoteCredentialSecretInjection::Pty => {
                service.validate_terminal_secret_input(&credential_id)?
            }
            crate::transport::relay_peer::RemoteCredentialSecretInjection::Computer => {
                return Err(DaemonError::LocalTransport {
                    operation: "home_credential_secret_resolve",
                    message: "Computer credentials require home-owned Room input; use paste_secret_to_computer".into(),
                });
            }
            crate::transport::relay_peer::RemoteCredentialSecretInjection::Workspace { .. } => {
                unreachable!("workspace resolution returned before the bound injections")
            }
        };

        let _vault_unlock = self
            .ensure_vault_unlocked_for_agent(
                &context.home_session_id,
                agent.id(),
                "home_credential_secret_resolve",
            )
            .await?;
        let secret_input = self
            .with_app_side_effect(|_| {
                self.authorize_home_credential_context(&context)?;
                let service = self.home_runtime_secret_service()?;
                match &injection {
                    crate::transport::relay_peer::RemoteCredentialSecretInjection::Browser {
                        target_url,
                    } => service
                        .validate_browser_secret_input_for_target_url(&credential_id, target_url)?,
                    crate::transport::relay_peer::RemoteCredentialSecretInjection::BrowserUsername {
                        target_url,
                    } => service.validate_browser_username_input_for_target_url(
                        &credential_id,
                        target_url,
                    )?,
                    crate::transport::relay_peer::RemoteCredentialSecretInjection::Pty => {
                        service.validate_terminal_secret_input(&credential_id)?
                    }
                    crate::transport::relay_peer::RemoteCredentialSecretInjection::Computer
                    | crate::transport::relay_peer::RemoteCredentialSecretInjection::Workspace {
                        ..
                    } => {
                        unreachable!("unbound Computer resolution was rejected before unlock")
                    }
                };

                let secret_input = self.with_forwarded_binding_operation(|| {
                    match injection {
                    crate::transport::relay_peer::RemoteCredentialSecretInjection::Browser {
                        target_url,
                    } => service.browser_secret_input_for_target_url(&credential_id, &target_url),
                    crate::transport::relay_peer::RemoteCredentialSecretInjection::BrowserUsername {
                        target_url,
                    } => {
                        let login = service
                            .browser_site_login_for_target_url(&credential_id, &target_url)?;
                        if login.username() == login.password() {
                            self.owned.room_secret_observations.register_credential_source(
                                &context.home_session_id,
                                service.credential_vault_key(&credential_id)?,
                            )?;
                            self.owned
                                .room_secret_observations
                                .register(&context.home_session_id, login.password())?;
                        }
                        Ok(login.username().to_owned())
                    }
                    crate::transport::relay_peer::RemoteCredentialSecretInjection::Pty => {
                        service.terminal_secret_input(&credential_id)
                    }
                    crate::transport::relay_peer::RemoteCredentialSecretInjection::Computer
                    | crate::transport::relay_peer::RemoteCredentialSecretInjection::Workspace {
                        ..
                    } => {
                        unreachable!(
                            "unbound Computer secret resolution was rejected before Vault access"
                        )
                    }
                }
                })?;
                Ok::<_, DaemonError>(secret_input)
            })
            .await?;
        Ok((credential_id, secret_input))
    }

    /// The home owner's Vault value for a file or command in the leased worker's workspace,
    /// asked for as the home agent the worker's run stands for.
    async fn resolve_forwarded_home_workspace_secret(
        &self,
        context: &crate::transport::relay_peer::RemoteExtensionInvocationContext,
        credential_id: String,
        target: &crate::config::VaultUseTarget,
    ) -> Result<(String, String), DaemonError> {
        let agent = self.authorize_home_credential_context(context)?;
        self.preflight_workspace_vault_use(agent.id(), &credential_id, target)?;
        let _vault_unlock = self
            .ensure_vault_unlocked_for_agent(
                &context.home_session_id,
                agent.id(),
                "home_credential_workspace_secret_resolve",
            )
            .await?;
        let mut value = self
            .read_agent_workspace_vault_value(
                agent.id(),
                &context.home_session_id,
                &credential_id,
                target,
                || self.authorize_home_credential_context(context).map(|_| ()),
            )
            .await?;
        Ok((credential_id, std::mem::take(&mut *value)))
    }

    async fn dispatch_forwarded_home_request_credential_secret(
        &self,
        context: &crate::transport::relay_peer::RemoteExtensionInvocationContext,
        agent: &crate::agent::AgentInstance,
        service: crate::secret::RuntimeSecretService,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.ensure_agent_can_manage_user_vault_for_agent(&context.home_session_id, agent)?;
        self.require_owners_consent_of_agent(agent.id())
            .map_err(crate::runtime::state::vault_owner_gate::vault_change_refusal)?;
        let _vault_unlock = self
            .ensure_vault_unlocked_for_agent(
                &context.home_session_id,
                agent.id(),
                "runtime_tool_request_credential_secret",
            )
            .await?;
        let args = serde_json::from_value::<
            crate::transport::runtime_tools::RequestCredentialSecretArgs,
        >(arguments)
        .map_err(|error| DaemonError::LocalTransport {
            operation: "runtime_tool_request_credential_secret",
            message: format!("invalid tool arguments: {error}"),
        })?;
        let (credential, custom_choice) = prepare_secret_card_credential_and_choice(
            stamp_runtime_credential_metadata_for_agent(
                credential_from_runtime_input(args.credential)?,
                Some(agent.id()),
                &context.home_session_id,
                agent.provider(),
                Some(&context.worker_provider_run_id),
            ),
            &args.prompt,
        )?;

        let vault_key = match &credential.source {
            crate::config::UserCredentialSourceConfig::Vault { key } => key.clone(),
            crate::config::UserCredentialSourceConfig::Env { .. }
            | crate::config::UserCredentialSourceConfig::File { .. } => {
                return Err(DaemonError::LocalTransport {
                    operation: "runtime_tool_request_credential_secret",
                    message: "runtime-created credentials must use a vault source".to_string(),
                });
            }
        };
        if let Some(max_length) = args.prompt.max_length {
            let effective_min = if args.prompt.username.is_some() {
                1
            } else {
                args.prompt.min_length.unwrap_or(1)
            };
            if max_length < effective_min {
                return Err(DaemonError::LocalTransport {
                    operation: "runtime_tool_request_credential_secret",
                    message: "prompt max_length must be greater than or equal to min_length"
                        .to_string(),
                });
            }
        }
        let secret_request = crate::session::RuntimeInteractionSecretRequest {
            credential: credential.clone(),
            overwrite: args.overwrite,
        };
        let build_interaction = |id: String, kernel_stores: bool| {
            let card = crate::session::RuntimeInteraction::new(
                id,
                agent.id(),
                crate::session::RuntimeInteractionKind::Choice,
                crate::session::RuntimeInteractionLevel::Critical,
                args.prompt.title.clone(),
                args.prompt.message.clone(),
                vec![crate::session::RuntimeInteractionChoice::new(
                    "cancel",
                    "Cancel",
                    "cancel",
                    Some(crate::session::RuntimeInteractionChoiceStyle::Danger),
                )],
                Some(custom_choice.clone()),
                args.prompt.timeout_sec,
                Some("cancel".to_string()),
            );
            if kernel_stores {
                card.with_secret_request(secret_request.clone())
            } else {
                card
            }
        };
        // Row 539: a leased agent inside a running turn uses the same single-card-per-secret path
        // as a local agent, and a non-turn retry joins any already-open card for the same need.
        if let Ok(task) = self.asking_task_for_turn(&context.home_session_id, agent.id()) {
            return self
                .raise_secret_card(
                    &task,
                    &context.home_session_id,
                    agent.id(),
                    &credential.id,
                    &vault_key,
                    |id| build_interaction(id, true),
                )
                .await;
        }
        if let Some(existing_id) = self.open_secret_card_for_need(
            &context.home_session_id,
            agent.id(),
            &credential.id,
            &vault_key,
        ) {
            return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "interaction_id": existing_id,
                    "credential_id": credential.id,
                    "status": "pending",
                    "deduplicated": true,
                }),
            });
        }
        let base = secret_card_base(&context.home_session_id, agent.id(), &vault_key);
        let interaction = build_interaction(
            format!(
                "credential-secret-{base}-{}",
                crate::session::unix_epoch_ms()
            ),
            false,
        );
        let interaction_id = interaction.id().to_string();
        let timeout_sec = interaction.timeout_sec();
        let resolution_rx = self
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("credential_secret"),
                &context.home_session_id,
                interaction,
            )
            .await?;
        if let Some(timeout_sec) = timeout_sec {
            let state = self.clone();
            let timeout_session_id = context.home_session_id.clone();
            let timeout_interaction_id = interaction_id;
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(timeout_sec)).await;
                let _ = state
                    .timeout_runtime_interaction(&timeout_session_id, &timeout_interaction_id)
                    .await;
            });
        }
        let resolution = match resolution_rx.await {
            Ok(resolution) => resolution,
            Err(_)
                if self
                    .owned
                    .kernel_stopping
                    .load(std::sync::atomic::Ordering::SeqCst) =>
            {
                PendingInteractionResolution {
                    status:
                        super::super::runtime_interaction_owned_state::RESTART_INTERRUPTED_STATUS,
                    choice_id: None,
                    reply: Some(
                        super::super::runtime_interaction_owned_state::RESTART_INTERRUPTED_MESSAGE
                            .into(),
                    ),
                    withdrawn: false,
                    files: Vec::new(),
                    site_login: false,
                }
            }
            Err(error) => {
                return Err(DaemonError::LocalTransport {
                    operation: "runtime_tool_request_credential_secret",
                    message: format!(
                        "credential secret interaction dropped before resolution: {error}"
                    ),
                });
            }
        };
        if resolution.status
            == super::super::runtime_interaction_owned_state::RESTART_INTERRUPTED_STATUS
        {
            return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "credential_id": credential.id,
                    "status": super::super::runtime_interaction_owned_state::RESTART_INTERRUPTED_STATUS,
                    "message": resolution.reply.unwrap_or_else(|| {
                        super::super::runtime_interaction_owned_state::RESTART_INTERRUPTED_MESSAGE
                            .to_string()
                    }),
                }),
            });
        }
        if resolution.is_timed_out() {
            return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "credential_id": credential.id,
                    "status": "timed_out",
                }),
            });
        }
        if resolution.explicit_choice() != Some("secret") {
            return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "credential_id": credential.id,
                    "status": if resolution.explicit_choice() == Some("cancel") {
                        "cancelled"
                    } else {
                        "timed_out"
                    },
                }),
            });
        }
        let secret = zeroize::Zeroizing::new(resolution.reply.ok_or_else(|| {
            DaemonError::LocalTransport {
                operation: "runtime_tool_request_credential_secret",
                message: "credential secret interaction resolved without a secret".to_string(),
            }
        })?);
        let mut credential = credential;
        if !resolution.site_login {
            if let Some(binding) = credential
                .metadata
                .as_mut()
                .and_then(|metadata| metadata.use_binding.as_mut())
            {
                if binding.value_kind == crate::config::VaultValueKind::SiteLogin {
                    binding.value_kind = crate::config::VaultValueKind::Secret;
                }
            }
        }
        let registry = crate::credential::CharioxCredentialRegistry::user()?;
        let result = self
            .upsert_observed_vault_credential(
                &service,
                &registry,
                credential,
                secret.as_str(),
                args.overwrite,
            )
            .await?;
        let mut payload = serde_json::json!({
            "credential_id": result.credential_id,
            "status": "stored",
        });
        if result.has_username {
            payload["has_username"] = true.into();
        }
        Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload })
    }

    pub fn authorize_home_credential_context(
        &self,
        context: &crate::transport::relay_peer::RemoteExtensionInvocationContext,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        super::home_extension_authorizer::authorize_remote_home_context(
            self,
            context,
            "home credential proxy",
        )
    }

    pub fn home_runtime_secret_service(
        &self,
    ) -> Result<crate::secret::RuntimeSecretService, DaemonError> {
        let user_config = self.owned.config_projection.snapshot().user_config;
        let credentials = crate::credential::load_user_credentials()?;
        crate::secret::RuntimeSecretService::with_vault_config(
            credentials,
            &user_config.credential_vault,
        )
    }
}
