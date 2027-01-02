// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Inbound relay peer request dispatch for leased runtimes and forwarded tools.

#[cfg(test)]
use crate::app::DaemonAppUpperExt as _;
use std::sync::Arc;

use base64::Engine;
use chariox_relay::protocol::{
    canonical_peer_daemon_id, EncryptedRelayPayload, RelayCallerIdentity, RelayError,
};
use tokio::sync::RwLock;

use crate::error::DaemonError;
use crate::runtime::router::CommandRouter;
use crate::transport::relay_crypto;
use crate::transport::relay_peer::{
    RelayPeerRequest, RelayPeerResponse, RELAY_PEER_PROTOCOL_VERSION,
};

use super::daemon_requests::RelayRequestOutcome;
use super::request_errors::{map_relay_error, relay_error};
use super::sender_identity::{
    require_bound_daemon_sender, require_bound_kernel_sender, require_bound_managed_context_sender,
    validate_optional_daemon_sender,
};
use super::RelayClientState;

fn is_shared_token_bootstrap_identity(identity: Option<&RelayCallerIdentity>) -> bool {
    match identity {
        None => true,
        Some(identity) => {
            identity.subject == "shared-token-bootstrap"
                && identity.token_id.is_none()
                && identity.public_key_thumbprint.is_none()
        }
    }
}

fn admitted_account_copy_sender<'a>(
    router: &CommandRouter,
    from_daemon_id: &str,
    requester_public_key: &str,
    caller_identity: Option<&'a RelayCallerIdentity>,
    encrypted_request: &EncryptedRelayPayload,
) -> Result<Option<&'a RelayCallerIdentity>, ()> {
    if let Ok(identity) = require_bound_managed_context_sender(caller_identity, encrypted_request) {
        return Ok(Some(identity));
    }
    if is_shared_token_bootstrap_identity(caller_identity)
        && router.runtime_state().is_admitted_private_slice_copy_home(
            stable_peer_daemon_id(from_daemon_id),
            requester_public_key,
        )
    {
        return Ok(None);
    }
    Err(())
}

pub(super) async fn handle_daemon_peer_request(
    router: &Arc<CommandRouter>,
    state: &Arc<RwLock<RelayClientState>>,
    from_daemon_id: &str,
    caller_identity: Option<RelayCallerIdentity>,
    encrypted_request: EncryptedRelayPayload,
) -> RelayRequestOutcome {
    handle_daemon_peer_request_inner(
        router,
        state,
        from_daemon_id,
        caller_identity,
        encrypted_request,
        false,
    )
    .await
}

pub(super) async fn handle_daemon_peer_request_inner(
    router: &Arc<CommandRouter>,
    state: &Arc<RwLock<RelayClientState>>,
    from_daemon_id: &str,
    caller_identity: Option<RelayCallerIdentity>,
    encrypted_request: EncryptedRelayPayload,
    via_direct: bool,
) -> RelayRequestOutcome {
    if let Err(error) =
        validate_optional_daemon_sender(caller_identity.as_ref(), &encrypted_request)
    {
        return RelayRequestOutcome {
            display_event: None,
            encrypted_response: None,
            error: Some(error),
        };
    }
    let (request, requester_public_key, daemon_private_key, daemon_id) = {
        let daemon_private_key = router.relay_private_key();
        let daemon_id = router.relay_daemon_id();
        let decrypted = match relay_crypto::decrypt_payload_for_private_key(
            &daemon_private_key,
            &encrypted_request,
        ) {
            Ok(payload) => payload,
            Err(_) => {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(relay_error(
                        "invalid_request",
                        "invalid encrypted relay peer request",
                        false,
                    )),
                };
            }
        };
        let request = match crate::transport::relay_peer::open_peer_plaintext::<RelayPeerRequest>(
            &decrypted.plaintext,
        ) {
            Ok(request) => request,
            Err(_) => {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(relay_error(
                        "invalid_request",
                        "invalid encrypted relay peer request",
                        false,
                    )),
                };
            }
        };
        (
            request,
            decrypted.sender_public_key,
            daemon_private_key,
            daemon_id,
        )
    };
    #[cfg(test)]
    if matches!(
        &request,
        RelayPeerRequest::InstallProviderAccountCopy { .. }
    ) && admitted_account_copy_sender(
        router,
        from_daemon_id,
        &requester_public_key,
        caller_identity.as_ref(),
        &encrypted_request,
    )
    .is_ok()
    {
        let release = {
            state
                .read()
                .await
                .test_observe_authenticated_peer_request(&request)
        };
        if let Some(release) = release {
            let _ = release.await;
        }
    }
    if let RelayPeerRequest::PeerDirectConnect { offer } = request {
        if via_direct {
            return RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(relay_error(
                    "peer_direct_unavailable",
                    "peer direct connect is only issued over the relay",
                    false,
                )),
            };
        }
        let stable_sender = stable_peer_daemon_id(from_daemon_id);
        let pinned_match = state
            .read()
            .await
            .pinned_peer_public_key(stable_sender)
            .as_deref()
            == Some(requester_public_key.as_str());
        if !pinned_match
            && require_bound_daemon_sender(caller_identity.as_ref(), &encrypted_request).is_err()
        {
            return RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(relay_error(
                    "unauthorized",
                    "peer direct connect requires an authenticated kernel peer",
                    false,
                )),
            };
        }
        let peer_direct = Arc::clone(&state.read().await.peer_direct);
        return match peer_direct
            .accept_peer_direct_connect(
                Arc::clone(router),
                Arc::clone(state),
                stable_sender,
                &requester_public_key,
                super::peer_direct::Admission::Relay(caller_identity),
                &offer,
            )
            .await
        {
            Ok(response) => {
                encrypt_peer_response(&daemon_private_key, &requester_public_key, response)
            }
            Err(error) => RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(error),
            },
        };
    }
    if let RelayPeerRequest::PeerDirectRenew { grant, sequence } = request {
        if via_direct {
            return RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(relay_error(
                    "peer_direct_unavailable",
                    "peer direct lease renewal requires the relay",
                    false,
                )),
            };
        }
        let stable_sender = stable_peer_daemon_id(from_daemon_id);
        let peer_direct = Arc::clone(&state.read().await.peer_direct);
        return match peer_direct.renew_peer_direct_lease(
            stable_sender,
            &requester_public_key,
            &grant,
            sequence,
            caller_identity,
        ) {
            Ok(response) => {
                encrypt_peer_response(&daemon_private_key, &requester_public_key, response)
            }
            Err(error) => RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(error),
            },
        };
    }
    let peer_direct = Arc::clone(&state.read().await.peer_direct);
    let dedup_key = super::peer_replay::PeerReplayKey::new(
        stable_peer_daemon_id(from_daemon_id),
        &encrypted_request,
    )
    .for_request(&request);
    if let RelayPeerRequest::RequestProviderAccountCopy { request } = request {
        let identity = match require_bound_managed_context_sender(
            caller_identity.as_ref(),
            &encrypted_request,
        ) {
            Ok(identity) => identity,
            Err(_) => {
                return encrypt_peer_response(
                    &daemon_private_key,
                    &requester_public_key,
                    RelayPeerResponse::ProviderAccountCopyFailed {
                        code: map_relay_error(&crate::provider_account_copy::failure(
                            "provider_account_copy_unauthorized",
                        ))
                        .code,
                    },
                );
            }
        };
        return peer_direct
            .dedup_run_checked(
                dedup_key,
                || async { Ok(()) },
                || async {
                    let result = router
                        .runtime_state()
                        .send_requested_provider_account_copy(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            identity,
                            request,
                        )
                        .await;
                    let response = match result {
                        Ok(
                            crate::provider_account_copy::ProviderAccountCopyOutcome::Installed(
                                receipt,
                            ),
                        ) => RelayPeerResponse::ProviderAccountCopyInstalled { receipt },
                        Ok(crate::provider_account_copy::ProviderAccountCopyOutcome::Waiting(
                            wait,
                        )) => RelayPeerResponse::ProviderAccountCopyWaiting { wait },
                        Err(error) => RelayPeerResponse::ProviderAccountCopyFailed {
                            code: map_relay_error(&error).code,
                        },
                    };
                    encrypt_peer_response(&daemon_private_key, &requester_public_key, response)
                },
            )
            .await;
    }
    if let RelayPeerRequest::ReadProviderAccountCopyReceipt { binding } = request {
        let identity = match admitted_account_copy_sender(
            router,
            from_daemon_id,
            &requester_public_key,
            caller_identity.as_ref(),
            &encrypted_request,
        ) {
            Ok(identity) => identity,
            Err(()) => {
                return encrypt_peer_response(
                    &daemon_private_key,
                    &requester_public_key,
                    RelayPeerResponse::ProviderAccountCopyFailed {
                        code: map_relay_error(&crate::provider_account_copy::failure(
                            "provider_account_copy_unauthorized",
                        ))
                        .code,
                    },
                );
            }
        };
        return peer_direct
            .dedup_run_checked(
                dedup_key,
                || async { Ok(()) },
                || async {
                    let result = router
                        .runtime_state()
                        .read_provider_account_copy_receipt(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            identity,
                            binding,
                        )
                        .await;
                    let response = match result {
                        Ok(response) => response,
                        Err(error) => RelayPeerResponse::ProviderAccountCopyFailed {
                            code: map_relay_error(&error).code,
                        },
                    };
                    encrypt_peer_response(&daemon_private_key, &requester_public_key, response)
                },
            )
            .await;
    }
    if let RelayPeerRequest::InstallVaultEntryCopy {
        binding,
        credential,
        secret,
    } = request
    {
        let identity = match require_bound_managed_context_sender(
            caller_identity.as_ref(),
            &encrypted_request,
        ) {
            Ok(identity) => identity,
            Err(_) => {
                return encrypt_peer_response(
                    &daemon_private_key,
                    &requester_public_key,
                    RelayPeerResponse::VaultEntryCopyFailed {
                        code: "vault_entry_copy_unauthorized".to_string(),
                        message:
                            "Sender is not authorized to install a Vault entry copy on this machine."
                                .to_string(),
                    },
                );
            }
        };
        return peer_direct
            .dedup_run_checked(
                dedup_key,
                || async { Ok(()) },
                || async {
                    let result = router
                        .runtime_state()
                        .install_vault_entry_copy(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            identity,
                            binding,
                            credential,
                            secret,
                        )
                        .await;
                    let response = match result {
                        Ok(response) => response,
                        Err(error) => {
                            let mapped = map_relay_error(&error);
                            let code = match &error {
                                crate::error::DaemonError::LocalTransport { operation, .. } => {
                                    (*operation).to_string()
                                }
                                _ => mapped.code,
                            };
                            RelayPeerResponse::VaultEntryCopyFailed {
                                code,
                                message: mapped.message,
                            }
                        }
                    };
                    encrypt_peer_response(&daemon_private_key, &requester_public_key, response)
                },
            )
            .await;
    }
    if let RelayPeerRequest::InstallProviderAccountCopy {
        binding,
        credential,
        token_issued_at_ms,
        resume_after_unlock,
        account_metadata,
    } = request
    {
        let identity = match admitted_account_copy_sender(
            router,
            from_daemon_id,
            &requester_public_key,
            caller_identity.as_ref(),
            &encrypted_request,
        ) {
            Ok(identity) => identity,
            Err(()) => {
                return encrypt_peer_response(
                    &daemon_private_key,
                    &requester_public_key,
                    RelayPeerResponse::ProviderAccountCopyFailed {
                        code: map_relay_error(&crate::provider_account_copy::failure(
                            "provider_account_copy_unauthorized",
                        ))
                        .code,
                    },
                );
            }
        };
        return peer_direct
            .dedup_run_checked(
                dedup_key,
                || async { Ok(()) },
                || async {
                    let result = router
                        .runtime_state()
                        .install_provider_account_copy(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            identity,
                            binding,
                            credential.issued_at(token_issued_at_ms),
                            resume_after_unlock,
                            account_metadata,
                        )
                        .await;
                    let response = match result {
                        Ok(response) => response,
                        Err(error) => RelayPeerResponse::ProviderAccountCopyFailed {
                            code: map_relay_error(&error).code,
                        },
                    };
                    encrypt_peer_response(&daemon_private_key, &requester_public_key, response)
                },
            )
            .await;
    }
    if let RelayPeerRequest::RenameProviderAccount {
        identity: account_identity,
        label,
        stamp,
    } = request
    {
        let identity = match admitted_account_copy_sender(
            router,
            from_daemon_id,
            &requester_public_key,
            caller_identity.as_ref(),
            &encrypted_request,
        ) {
            Ok(identity) => identity,
            Err(()) => {
                return encrypt_peer_response(
                    &daemon_private_key,
                    &requester_public_key,
                    RelayPeerResponse::ProviderAccountRenamed {
                        outcome: crate::account_profile::RemoteAccountRenameOutcome::Unauthorized,
                    },
                );
            }
        };
        return peer_direct
            .dedup_run_checked(
                dedup_key,
                || async { Ok(()) },
                || async {
                    let response = router
                        .runtime_state()
                        .handle_remote_provider_account_rename(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            identity,
                            account_identity,
                            label,
                            stamp,
                        )
                        .await;
                    encrypt_peer_response(&daemon_private_key, &requester_public_key, response)
                },
            )
            .await;
    }
    if let RelayPeerRequest::SetProviderAccountClaudeMode {
        identity: account_identity,
        claude_mode,
        stamp,
    } = request
    {
        let identity = match admitted_account_copy_sender(
            router,
            from_daemon_id,
            &requester_public_key,
            caller_identity.as_ref(),
            &encrypted_request,
        ) {
            Ok(identity) => identity,
            Err(()) => {
                return encrypt_peer_response(
                    &daemon_private_key,
                    &requester_public_key,
                    RelayPeerResponse::ProviderAccountClaudeModeUpdated {
                        outcome: crate::account_profile::RemoteAccountRenameOutcome::Unauthorized,
                    },
                );
            }
        };
        return peer_direct
            .dedup_run_checked(
                dedup_key,
                || async { Ok(()) },
                || async {
                    let response = router
                        .runtime_state()
                        .handle_remote_provider_account_claude_mode(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            identity,
                            account_identity,
                            claude_mode,
                            stamp,
                        )
                        .await;
                    encrypt_peer_response(&daemon_private_key, &requester_public_key, response)
                },
            )
            .await;
    }
    let disposable_home_caller =
        if router.kernel_runtime_role() == crate::config::KernelRuntimeRole::RemoteLeaseWorker {
            router.enrolled_lease_worker_home_caller().ok()
        } else {
            None
        };
    let confirmed_disposable_worker = disposable_home_caller.is_some();
    if managed_context_request(&request)
        && crate::runtime::kernel_runtime_role_policy::ensure_managed_context_import_allowed(
            router.kernel_runtime_role(),
            confirmed_disposable_worker,
        )
        .is_err()
    {
        return encrypt_peer_response(
            &daemon_private_key,
            &requester_public_key,
            RelayPeerResponse::ManagedContextImportFailed {
                code: "kernel_runtime_role_denied".to_string(),
                retryable: false,
            },
        );
    }
    let is_lease_worker =
        router.kernel_runtime_role() == crate::config::KernelRuntimeRole::RemoteLeaseWorker;
    // The managed startup check reads a probe file of this machine through the relay. On a
    // leased worker that is the one file request it answers, and only from itself.
    let own_startup_file_probe = is_lease_worker
        && matches!(&request, RelayPeerRequest::ReadMachineFile { .. })
        && canonical_peer_daemon_id(from_daemon_id) == Some(daemon_id.as_str());
    let lease_worker_caller = if !managed_context_request(&request)
        && !own_startup_file_probe
        && (is_lease_worker
            || matches!(
                &request,
                RelayPeerRequest::CreateExecutionLease { .. } | RelayPeerRequest::AgentMove { .. }
            )
            || lease_resource(&request).is_some())
    {
        if is_lease_worker && !lease_worker_peer_request_allowed(&request) {
            return RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(relay_error(
                    "kernel_runtime_role_denied",
                    "remote lease worker rejects non-lease peer authority",
                    false,
                )),
            };
        }
        let caller = match if is_lease_worker {
            authenticated_lease_worker_caller(
                router,
                from_daemon_id,
                caller_identity.as_ref(),
                &encrypted_request,
            )
        } else {
            ordinary_lease_caller(from_daemon_id, caller_identity.as_ref(), &encrypted_request)
        } {
            Ok(caller) => caller,
            Err(error) => {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(error),
                };
            }
        };
        if let RelayPeerRequest::AgentMove { request: movement } = &request {
            let identity = movement.identity();
            if caller.home_kernel_id != identity.home_kernel_id
                || canonical_peer_daemon_id(from_daemon_id)
                    != Some(identity.home_kernel_id.as_str())
                || crate::runtime::terminal_pairings::public_key_thumbprint(&requester_public_key)
                    != identity.home_key_thumbprint
                || (caller_identity
                    .as_ref()
                    .and_then(|identity| identity.user_id.as_deref())
                    .is_some()
                    && caller.owner_user_id != identity.owner_user_id)
            {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(relay_error(
                        "unauthorized",
                        "move claims do not match the authenticated home kernel",
                        false,
                    )),
                };
            }
        }
        if let RelayPeerRequest::CreateExecutionLease {
            home_kernel_id,
            owner_user_id,
            ..
        } = &request
        {
            if caller.home_kernel_id != *home_kernel_id
                || (caller_identity
                    .as_ref()
                    .and_then(|identity| identity.user_id.as_deref())
                    .is_some()
                    && caller.owner_user_id != *owner_user_id)
            {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(relay_error(
                        "unauthorized",
                        "execution lease claims do not match the authenticated home kernel",
                        false,
                    )),
                };
            }
        } else if let Some(resource) = lease_resource(&request) {
            let authorization = match resource {
                LeaseResource::ExecutionLease(lease_id) => {
                    router
                        .relay_authorize_execution_lease_caller(lease_id, caller.clone())
                        .await
                }
                LeaseResource::LeasedAgent(leased_agent_id) => {
                    router
                        .relay_authorize_leased_agent_caller(leased_agent_id, caller.clone())
                        .await
                }
            };
            if let Err(error) = authorization {
                // Caller identity/enrollment was authenticated above. When a
                // restart lost both the resource and its caller map, report its
                // absence only for cleanup, and for a stop: a home that gave the
                // turn up waits for that answer. Existing/mismatched owners remain
                // unauthorized, and other operations retain their auth gating.
                let absent_cleanup = matches!(
                    (&request, &error),
                    (
                        RelayPeerRequest::DestroyLeasedAgent { .. }
                            | RelayPeerRequest::CancelLeasedPrompt { .. },
                        DaemonError::LeasedAgentNotFound { .. }
                    ) | (
                        RelayPeerRequest::DestroyExecutionLease { .. },
                        DaemonError::ExecutionLeaseNotFound { .. }
                    ) | (
                        RelayPeerRequest::AgentMove {
                            request: crate::agent_move::peer::AgentMovePeerRequest::ProbeSource { .. }
                                | crate::agent_move::peer::AgentMovePeerRequest::PrepareSource { .. },
                        },
                        DaemonError::LeasedAgentNotFound { .. }
                    )
                );
                if absent_cleanup {
                    return RelayRequestOutcome {
                        display_event: None,
                        encrypted_response: None,
                        error: Some(map_relay_error(&error)),
                    };
                }
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(relay_error(
                        "unauthorized",
                        "authenticated home kernel does not own the leased resource",
                        false,
                    )),
                };
            }
        }
        Some(caller)
    } else {
        None
    };
    let managed_context_caller = if managed_context_request(&request) {
        let identity = match require_bound_managed_context_sender(
            caller_identity.as_ref(),
            &encrypted_request,
        ) {
            Ok(identity) => identity.clone(),
            Err(error) => {
                return encrypt_peer_response(
                    &daemon_private_key,
                    &requester_public_key,
                    managed_context_failure_from_relay(&error),
                );
            }
        };
        let source_kernel_id = stable_peer_daemon_id(from_daemon_id);
        if source_kernel_id.trim().is_empty() {
            return encrypt_peer_response(
                &daemon_private_key,
                &requester_public_key,
                RelayPeerResponse::ManagedContextImportFailed {
                    code: "unauthorized".to_string(),
                    retryable: false,
                },
            );
        }
        Some((identity, source_kernel_id.to_string()))
    } else {
        None
    };
    let same_owner_request = matches!(
        &request,
        RelayPeerRequest::ListWorkflowNotificationSources { .. }
            | RelayPeerRequest::SubscribeWorkflowNotifications { .. }
            | RelayPeerRequest::UnsubscribeWorkflowNotifications { .. }
            | RelayPeerRequest::DeliverWorkflowNotification { .. }
    ) || project_environment_request(&request)
        || peer_agent_request(&request)
        || machine_file_request(&request)
        || contacts_request(&request);
    if same_owner_request {
        // The existing relay projects home-kernel claims to a bound Machine
        // identity for peer requests (the same seam used by execution leases).
        let identity = match require_bound_managed_context_sender(
            caller_identity.as_ref(),
            &encrypted_request,
        ) {
            Ok(identity) => identity,
            Err(error) => {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(error),
                }
            }
        };
        let Some(sender) = canonical_peer_daemon_id(from_daemon_id) else {
            return RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(relay_error(
                    "unauthorized",
                    "peer sender kernel invalid",
                    false,
                )),
            };
        };
        // A slice asks its home for files; no other same-owner request comes from one.
        if (sender.starts_with("slice:") && !machine_file_request(&request))
            || identity.subject.trim().is_empty()
            || (identity.subject_kind == chariox_relay::auth::RelaySubjectKind::Kernel
                && identity.subject != sender)
        {
            return RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(relay_error(
                    "unauthorized",
                    "peer sender kernel mismatch",
                    false,
                )),
            };
        }
        let owner = if project_environment_request(&request) {
            router.environment_peer_user_id(identity)
        } else if machine_file_request(&request) {
            router.machine_file_peer_user_id(identity, sender, &requester_public_key)
        } else {
            router.same_owner_peer_user_id(identity)
        };
        let Some(owner) = owner else {
            return RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(relay_error(
                    "unauthorized",
                    "this request requires the same authenticated owner and realm",
                    false,
                )),
            };
        };
        let is_project_env = project_environment_request(&request);
        let is_machine_file = machine_file_request(&request);
        let is_contacts = contacts_request(&request);
        let recheck_owner = || {
            let ok = if is_project_env {
                router.environment_peer_user_id(identity).is_some()
            } else if is_machine_file {
                router
                    .machine_file_peer_user_id(identity, sender, &requester_public_key)
                    .is_some()
            } else {
                router.same_owner_peer_user_id(identity).is_some()
            };
            async move {
                if ok {
                    Ok(())
                } else {
                    Err(RelayRequestOutcome {
                        display_event: None,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "unauthorized",
                            "this request requires the same authenticated owner and realm",
                            false,
                        )),
                    })
                }
            }
        };
        if peer_agent_request(&request) {
            // The stamp names the acting agent's kernel; only the authenticated link may fill it.
            if !peer_agent_stamp_matches(&request, from_daemon_id) {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(relay_error(
                        "unauthorized",
                        "peer sender kernel mismatch",
                        false,
                    )),
                };
            }
            state.write().await.remember_peer_public_key(
                stable_peer_daemon_id(from_daemon_id),
                requester_public_key.clone(),
            );
            return peer_direct
                .dedup_run_checked(dedup_key, recheck_owner, || async {
                    let response = match router
                        .relay_peer_agent(stable_peer_daemon_id(from_daemon_id), &owner, request)
                        .await
                    {
                        Ok(response) => response,
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            }
                        }
                    };
                    encrypt_peer_response(&daemon_private_key, &requester_public_key, response)
                })
                .await;
        }
        state.write().await.remember_peer_public_key(
            stable_peer_daemon_id(from_daemon_id),
            requester_public_key.clone(),
        );
        return peer_direct
            .dedup_run_checked(dedup_key, recheck_owner, || async {
                if is_machine_file || is_contacts {
                    let answered = if is_contacts {
                        router.relay_person_contacts(sender, request).await
                    } else {
                        router.relay_machine_files(sender, request).await
                    };
                    let response = match answered {
                        Ok(response) => response,
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            }
                        }
                    };
                    return encrypt_peer_response(
                        &daemon_private_key,
                        &requester_public_key,
                        response,
                    );
                }
                let outcome = if is_project_env {
                    router.relay_project_environment(&owner, request)
                } else {
                    router.relay_workflow_notification(
                        stable_peer_daemon_id(from_daemon_id),
                        &owner,
                        request,
                    )
                };
                let response = match outcome {
                    Ok(response) => response,
                    Err(error) => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(map_relay_error(&error)),
                        }
                    }
                };
                encrypt_peer_response(&daemon_private_key, &requester_public_key, response)
            })
            .await;
    }
    #[cfg(test)]
    let test_peer_request_release = {
        let state = state.read().await;
        state.test_observe_authenticated_peer_request(&request)
    };
    #[cfg(test)]
    if let Some(release) = test_peer_request_release {
        let _ = release.await;
    }
    if !from_daemon_id.trim().is_empty()
        && !matches!(
            &request,
            RelayPeerRequest::RefreshManagedSliceRelayToken { .. }
        )
    {
        state.write().await.remember_peer_public_key(
            stable_peer_daemon_id(from_daemon_id),
            requester_public_key.clone(),
        );
    }

    let peer_router = Arc::new(
        router.with_relay_peer_authority(
            crate::runtime::relay_peer_authority::RelayPeerAuthority {
                kernel_id: stable_peer_daemon_id(from_daemon_id).to_string(),
                public_key: requester_public_key.clone(),
                sender_bound: require_bound_daemon_sender(
                    caller_identity.as_ref(),
                    &encrypted_request,
                )
                .is_ok()
                    || state
                        .read()
                        .await
                        .pinned_peer_public_key(stable_peer_daemon_id(from_daemon_id))
                        .as_deref()
                        == Some(requester_public_key.as_str()),
                owners_kernel: require_bound_daemon_sender(
                    caller_identity.as_ref(),
                    &encrypted_request,
                )
                .is_ok()
                    && caller_identity.as_ref().is_some_and(|identity| {
                        router
                            .peer_is_owners_kernel(identity, stable_peer_daemon_id(from_daemon_id))
                    }),
            },
        ),
    );
    let recheck_lease_target = if matches!(
        &request,
        RelayPeerRequest::DestroyLeasedAgent { .. }
            | RelayPeerRequest::DestroyExecutionLease { .. }
    ) {
        None
    } else {
        lease_resource(&request).map(|res| match res {
            LeaseResource::ExecutionLease(id) => (true, id.to_string()),
            LeaseResource::LeasedAgent(id) => (false, id.to_string()),
        })
    };
    let recheck_lease_caller = lease_worker_caller.clone();
    let recheck_router = Arc::clone(router);
    let recheck_peer_router = Arc::clone(&peer_router);
    let recheck_request = request.clone();
    let recheck_auth = move || {
        let target = recheck_lease_target.clone();
        let caller = recheck_lease_caller.clone();
        let router = Arc::clone(&recheck_router);
        let peer_router = Arc::clone(&recheck_peer_router);
        let req = recheck_request.clone();
        async move {
            if let (Some((is_exec_lease, id)), Some(caller)) = (target, caller) {
                let auth = if is_exec_lease {
                    router
                        .relay_authorize_execution_lease_caller(&id, caller)
                        .await
                } else {
                    router
                        .relay_authorize_leased_agent_caller(&id, caller)
                        .await
                };
                if auth.is_err() {
                    return Err(RelayRequestOutcome {
                        display_event: None,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "unauthorized",
                            "authenticated home kernel does not own the leased resource",
                            false,
                        )),
                    });
                }
            }
            if let Err(error) = peer_router.authorize_forwarded_peer_request(&req).await {
                return Err(RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(map_relay_error(&error)),
                });
            }
            Ok(())
        }
    };
    peer_direct
        .dedup_run_checked(dedup_key, recheck_auth, || async {
            let router = match peer_router.authorize_forwarded_peer_request(&request).await {
                Ok(router) => Arc::new(router),
                Err(error) => {
                    return RelayRequestOutcome {
                        display_event: None,
                        encrypted_response: None,
                        error: Some(map_relay_error(&error)),
                    }
                }
            };
            let response = match request {
                RelayPeerRequest::AgentMove { request } => {
                    match router.relay_agent_move(request, lease_worker_caller).await {
                        Ok(response) => RelayPeerResponse::AgentMove { response },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            }
                        }
                    }
                }
                RelayPeerRequest::SetLeasedComputerGrant {
                    leased_agent_id,
                    epoch,
                    grant,
                } => {
                    match router
                        .runtime_state()
                        .install_leased_computer_grant(&leased_agent_id, &epoch, grant)
                        .await
                    {
                        Ok(()) => RelayPeerResponse::LeasedComputerGrantUpdated {},
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::CheckLeasedComputerGrant { context, epoch } => {
                    match router
                        .runtime_state()
                        .check_leased_computer_grant(&context, &epoch)
                    {
                        Ok(grant) => RelayPeerResponse::LeasedComputerGrantChecked { grant },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ListWorkflowNotificationSources { .. }
                | RelayPeerRequest::SubscribeWorkflowNotifications { .. }
                | RelayPeerRequest::UnsubscribeWorkflowNotifications { .. }
                | RelayPeerRequest::DeliverWorkflowNotification { .. }
                | RelayPeerRequest::PeerAgentMessage { .. }
                | RelayPeerRequest::PeerAppMessage { .. }
                | RelayPeerRequest::PeerAgentCancel { .. }
                | RelayPeerRequest::SetWorkflowResponsible { .. }
                | RelayPeerRequest::ApplyWorkflowResponsible { .. }
                | RelayPeerRequest::SubscribePeerAgent { .. }
                | RelayPeerRequest::UnsubscribePeerAgent { .. }
                | RelayPeerRequest::SpawnRoomPeer { .. }
                | RelayPeerRequest::DeleteRoomPeer { .. }
                | RelayPeerRequest::StartRoomWorkflow { .. }
                | RelayPeerRequest::DeliverPeerAgentOutcome { .. }
                | RelayPeerRequest::WatchMachineFiles { .. }
                | RelayPeerRequest::UnwatchMachineFiles { .. }
                | RelayPeerRequest::MachineFilesChanged { .. }
                | RelayPeerRequest::StatMachinePath { .. }
                | RelayPeerRequest::ListMachineDirectory { .. }
                | RelayPeerRequest::ReadMachineFile { .. }
                | RelayPeerRequest::DeleteMachinePath { .. }
                | RelayPeerRequest::TrashMachineFiles { .. }
                | RelayPeerRequest::RestoreMachineTrash { .. }
                | RelayPeerRequest::StartFileTransfer { .. }
                | RelayPeerRequest::GetFileTransfer { .. }
                | RelayPeerRequest::CancelFileTransfer { .. }
                | RelayPeerRequest::JoinFolderSyncPeer { .. }
                | RelayPeerRequest::GetFolderSyncManifest { .. }
                | RelayPeerRequest::FolderSyncNotify { .. }
                | RelayPeerRequest::ReadContactChanges { .. }
                | RelayPeerRequest::ContactsChanged { .. }
                | RelayPeerRequest::ReadContactPhoto { .. }
                | RelayPeerRequest::ReadProjectEnvironment { .. }
                | RelayPeerRequest::PullProjectEnvironmentSecret { .. }
                | RelayPeerRequest::PullProjectEnvironmentFile { .. }
                | RelayPeerRequest::PullProjectEnvironmentRegistration { .. }
                | RelayPeerRequest::RunProjectEnvironmentSetup { .. }
                | RelayPeerRequest::GetProjectEnvironmentOperation { .. }
                | RelayPeerRequest::CancelProjectEnvironmentOperation { .. } => {
                    unreachable!("same-owner requests handled above")
                }
                RelayPeerRequest::RoomBrowserController {
                    session_id,
                    slice_id,
                    command,
                } => {
                    match router
                        .relay_room_browser_controller(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            &session_id,
                            &slice_id,
                            command,
                        )
                        .await
                    {
                        Ok(result) => RelayPeerResponse::RoomBrowserController {
                            session_id,
                            slice_id,
                            result,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::OpenRoomSharedDisplay {
                    session_id,
                    slice_id,
                    lease_id,
                    viewer_public_key,
                    audience,
                    offer,
                    viewport,
                    target,
                } => {
                    match router
                        .runtime_state()
                        .execute_bound_room_shared_display_open(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            &session_id,
                            &slice_id,
                            &lease_id,
                            viewer_public_key,
                            audience,
                            offer,
                            viewport,
                            target,
                        )
                        .await
                    {
                        Ok(result) => RelayPeerResponse::RoomSharedDisplay {
                            session_id,
                            slice_id,
                            result,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            }
                        }
                    }
                }
                RelayPeerRequest::RoomSharedDisplay {
                    session_id,
                    slice_id,
                    lease_id,
                    command,
                } => {
                    match router
                        .runtime_state()
                        .execute_bound_room_shared_display(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            &session_id,
                            &slice_id,
                            &lease_id,
                            command,
                        )
                        .await
                    {
                        Ok(result) => RelayPeerResponse::RoomSharedDisplay {
                            session_id,
                            slice_id,
                            result,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            }
                        }
                    }
                }
                RelayPeerRequest::OpenRoomDisplay {
                    session_id,
                    slice_id,
                    viewer_public_key,
                } => {
                    match router
                        .relay_open_room_display(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            &session_id,
                            &slice_id,
                            viewer_public_key,
                        )
                        .await
                    {
                        Ok(endpoint) => RelayPeerResponse::RoomDisplayOpened {
                            session_id,
                            slice_id,
                            endpoint,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::CaptureRoomScreenshot {
                    session_id,
                    slice_id,
                } => {
                    match router
                        .relay_capture_room_screenshot(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            &session_id,
                            &slice_id,
                        )
                        .await
                    {
                        Ok(artifact) => RelayPeerResponse::RoomScreenshotCaptured {
                            session_id,
                            slice_id,
                            artifact,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ReadRoomScreenshotChunk {
                    session_id,
                    slice_id,
                    artifact_id,
                    offset,
                    max_bytes,
                } => {
                    match router.relay_read_room_screenshot_chunk(
                        stable_peer_daemon_id(from_daemon_id),
                        &requester_public_key,
                        &session_id,
                        &slice_id,
                        &artifact_id,
                        offset,
                        max_bytes,
                    ) {
                        Ok(chunk) => RelayPeerResponse::RoomScreenshotChunk {
                            session_id,
                            slice_id,
                            chunk,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ObserveRoomComputer {
                    session_id,
                    slice_id,
                    call,
                } => {
                    match router
                        .relay_observe_room_computer(
                            stable_peer_daemon_id(from_daemon_id),
                            &requester_public_key,
                            &session_id,
                            &slice_id,
                            call,
                        )
                        .await
                    {
                        Ok(result) => RelayPeerResponse::RoomComputerObserved {
                            session_id,
                            slice_id,
                            result:
                                crate::transport::relay_peer::RemoteRoomComputerObservationResult(
                                    result,
                                ),
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::InstallProviderAccountCopy { .. }
                | RelayPeerRequest::RenameProviderAccount { .. }
                | RelayPeerRequest::SetProviderAccountClaudeMode { .. }
                | RelayPeerRequest::InstallVaultEntryCopy { .. }
                | RelayPeerRequest::RequestProviderAccountCopy { .. }
                | RelayPeerRequest::ReadProviderAccountCopyReceipt { .. } => {
                    unreachable!("account/vault copy is admitted before generic peer dispatch")
                }
                RelayPeerRequest::Ping { value } => RelayPeerResponse::Pong {
                    value,
                    daemon_id,
                    relay_peer_protocol_version: Some(RELAY_PEER_PROTOCOL_VERSION),
                },
                RelayPeerRequest::InstallManagedSliceRelayToken {
                    slice_id,
                    owner_kernel_id,
                    owner_machine_id,
                    activation_nonce,
                    relay_token,
                    expires_at_ms,
                    relay_recovery_token,
                    recovery_expires_at_ms,
                } => {
                    let identity =
                        require_bound_daemon_sender(caller_identity.as_ref(), &encrypted_request);
                    let authorized = identity.is_ok_and(|identity| {
                        stable_peer_daemon_id(from_daemon_id) == owner_kernel_id
                            && match identity.subject_kind {
                                chariox_relay::auth::RelaySubjectKind::Kernel => {
                                    identity.subject == owner_kernel_id
                                }
                                chariox_relay::auth::RelaySubjectKind::Machine => {
                                    identity.subject == owner_machine_id
                                }
                                _ => false,
                            }
                    });
                    if !authorized {
                        RelayPeerResponse::ManagedSliceRelayTokenFailed {
                            code: "unauthorized".to_string(),
                            retryable: false,
                        }
                    } else {
                        match router
                            .install_managed_slice_relay_token(
                                crate::runtime::router::ManagedSliceRelayTokenInstallRequest {
                                    slice_id: slice_id.clone(),
                                    owner_kernel_id: owner_kernel_id.clone(),
                                    owner_machine_id: owner_machine_id.clone(),
                                    relay_token: relay_token.into_inner(),
                                    expires_at_ms,
                                    relay_recovery_token: relay_recovery_token.into_inner(),
                                    recovery_expires_at_ms,
                                    owner_public_key: requester_public_key.clone(),
                                },
                            )
                            .await
                        {
                            Ok(()) => {
                                state
                            .write()
                            .await
                            .stage_managed_slice_activation_confirmation(
                            super::connection_state::PendingManagedSliceActivationConfirmation::new(
                                slice_id.clone(),
                                owner_kernel_id.clone(),
                                requester_public_key.clone(),
                                daemon_id.clone(),
                                activation_nonce.clone(),
                            ),
                        );
                                RelayPeerResponse::ManagedSliceRelayTokenInstalled {
                                    slice_id,
                                    activation_nonce,
                                    relay_peer_protocol_version: RELAY_PEER_PROTOCOL_VERSION,
                                }
                            }
                            Err(error) => managed_slice_token_failure_response(&error),
                        }
                    }
                }
                RelayPeerRequest::ConfirmManagedSliceRelayToken {
                    slice_id,
                    owner_kernel_id,
                    worker_kernel_id,
                    activation_nonce,
                } => {
                    let identity =
                        require_bound_kernel_sender(caller_identity.as_ref(), &encrypted_request);
                    let authorized = match identity {
                        Ok(identity)
                            if daemon_id == owner_kernel_id
                                && stable_peer_daemon_id(from_daemon_id) == worker_kernel_id =>
                        {
                            state.write().await.confirm_managed_slice_relay_activation(
                                &slice_id,
                                &worker_kernel_id,
                                &identity.subject,
                                &requester_public_key,
                                &activation_nonce,
                            )
                        }
                        _ => false,
                    };
                    if authorized {
                        RelayPeerResponse::ManagedSliceRelayTokenActivated {
                            slice_id,
                            activation_nonce,
                            relay_peer_protocol_version: RELAY_PEER_PROTOCOL_VERSION,
                        }
                    } else {
                        RelayPeerResponse::ManagedSliceRelayTokenFailed {
                            code: "unauthorized".to_string(),
                            retryable: false,
                        }
                    }
                }
                RelayPeerRequest::RefreshManagedSliceRelayToken {
                    slice_id,
                    owner_kernel_id,
                    worker_kernel_id,
                } => {
                    let stable_worker_kernel_id = stable_peer_daemon_id(from_daemon_id);
                    let identity = caller_identity.as_ref();
                    let worker_identity = if stable_worker_kernel_id != worker_kernel_id {
                        None
                    } else if let Ok(bound) =
                        require_bound_kernel_sender(identity, &encrypted_request)
                    {
                        Some(bound.subject.clone())
                    } else {
                        // The narrow bootstrap token is deliberately unkeyed. The router
                        // claims this daemon id and encrypted sender key before it asks
                        // Cloud for the key-bound runtime and recovery tokens.
                        scoped_unbound_kernel_subject(identity)
                    };
                    if let Some(worker_relay_subject) = worker_identity {
                        match router
                            .refresh_managed_slice_relay_token(
                                &slice_id,
                                &owner_kernel_id,
                                &worker_kernel_id,
                                &worker_relay_subject,
                                &requester_public_key,
                            )
                            .await
                        {
                            Ok((
                                relay_token,
                                expires_at_ms,
                                relay_recovery_token,
                                recovery_expires_at_ms,
                            )) => RelayPeerResponse::ManagedSliceRelayTokenRefreshed {
                                slice_id,
                                relay_token:
                                    crate::transport::relay_peer::RelayManagedSliceToken::new(
                                        relay_token,
                                    ),
                                expires_at_ms,
                                relay_recovery_token:
                                    crate::transport::relay_peer::RelayManagedSliceToken::new(
                                        relay_recovery_token,
                                    ),
                                recovery_expires_at_ms,
                                relay_peer_protocol_version: RELAY_PEER_PROTOCOL_VERSION,
                            },
                            Err(error) => managed_slice_token_failure_response(&error),
                        }
                    } else {
                        RelayPeerResponse::ManagedSliceRelayTokenFailed {
                            code: "unauthorized".to_string(),
                            retryable: false,
                        }
                    }
                }
                RelayPeerRequest::CreateExecutionLease {
                    home_kernel_id,
                    home_session_id,
                    home_agent_id,
                    home_agent_metaagent,
                    owner_user_id,
                } => {
                    let lease = if let Some(caller) = lease_worker_caller {
                        router
                            .relay_create_bound_execution_lease(
                                &home_kernel_id,
                                &home_session_id,
                                &home_agent_id,
                                home_agent_metaagent,
                                &owner_user_id,
                                caller,
                            )
                            .await
                    } else {
                        router
                            .relay_create_execution_lease(
                                &home_kernel_id,
                                &home_session_id,
                                &home_agent_id,
                                home_agent_metaagent,
                                &owner_user_id,
                            )
                            .await
                    };
                    match lease {
                        Ok(lease) => RelayPeerResponse::ExecutionLeaseCreated {
                            lease,
                            relay_peer_protocol_version: RELAY_PEER_PROTOCOL_VERSION,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::DestroyExecutionLease { lease_id } => {
                    let destroyed = router.relay_destroy_execution_lease(&lease_id).await;
                    match destroyed {
                        Ok(_) => RelayPeerResponse::ExecutionLeaseDestroyed { lease_id },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::SpawnLeasedAgent {
                    lease_id,
                    provider,
                    account_profile,
                    model,
                    effort,
                    service_tier,
                    service_tier_inherited,
                    execution_mode,
                    permission_level,
                    workspace_live_sync_mode,
                    worktree_id,
                    worktree_placement,
                } => {
                    let leased_agent = router
                        .relay_create_leased_agent(
                            &lease_id,
                            &provider,
                            &account_profile,
                            model,
                            effort,
                            service_tier,
                            service_tier_inherited,
                            execution_mode,
                            permission_level,
                            workspace_live_sync_mode,
                            worktree_id,
                            worktree_placement,
                        )
                        .await;
                    match leased_agent {
                        Ok(leased_agent) => RelayPeerResponse::LeasedAgentSpawned { leased_agent },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::DestroyLeasedAgent { leased_agent_id } => {
                    let destroyed = router.relay_destroy_leased_agent(&leased_agent_id).await;
                    match destroyed {
                        Ok(_) => RelayPeerResponse::LeasedAgentDestroyed { leased_agent_id },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::UpdateLeasedAgentConfig {
                    leased_agent_id,
                    execution_mode,
                    permission_level,
                } => {
                    let updated = router
                        .relay_update_leased_agent_config(
                            &leased_agent_id,
                            execution_mode,
                            permission_level,
                        )
                        .await;
                    match updated {
                        Ok(leased_agent) => {
                            RelayPeerResponse::LeasedAgentConfigUpdated { leased_agent }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::UpdateLeasedAgentProfile {
                    leased_agent_id,
                    provider,
                    account_profile,
                    model,
                    effort,
                    service_tier,
                } => {
                    let updated = router
                        .relay_update_leased_agent_profile(
                            &leased_agent_id,
                            provider,
                            account_profile,
                            model,
                            effort,
                            service_tier,
                        )
                        .await;
                    match updated {
                        Ok(leased_agent) => {
                            RelayPeerResponse::LeasedAgentProfileUpdated { leased_agent }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::UpdateLeasedAgentMetaMode {
                    leased_agent_id,
                    active,
                } => {
                    let updated = router
                        .relay_update_leased_agent_meta_mode(&leased_agent_id, active)
                        .await;
                    match updated {
                        Ok(leased_agent) => {
                            RelayPeerResponse::LeasedAgentMetaModeUpdated { leased_agent }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                request @ (RelayPeerRequest::ReadLeasedAgentFile { .. }
                | RelayPeerRequest::WriteLeasedAgentFile { .. }
                | RelayPeerRequest::DiscardLeasedAgentFile { .. }) => {
                    match router.relay_leased_agent_file(request).await {
                        Ok(response) => response,
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::UpdateLeasedAgentRemoteExtensionManifest {
                    leased_agent_id,
                    remote_extension_manifest,
                } => {
                    let updated = router
                        .relay_update_leased_agent_remote_extension_manifest(
                            &leased_agent_id,
                            remote_extension_manifest,
                        )
                        .await;
                    match updated {
                        Ok(()) => RelayPeerResponse::LeasedAgentRemoteExtensionManifestUpdated {
                            leased_agent_id,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::SetLeasedAgentDeadline {
                    leased_agent_id,
                    deadline_ms,
                } => {
                    let armed = router
                        .relay_set_leased_agent_deadline(&leased_agent_id, deadline_ms)
                        .await;
                    match armed {
                        Ok(()) => RelayPeerResponse::LeasedAgentDeadlineSet { leased_agent_id },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::LaunchLeasedNativeProviderRun {
                    leased_agent_id,
                    adapter_key,
                    provider,
                    account_profile,
                    model,
                    variant,
                    structured_endpoint,
                    provider_session_id,
                    required_mcps,
                    remote_extension_manifest,
                } => {
                    let launched = router
                        .relay_launch_leased_native_provider_run(
                            &leased_agent_id,
                            &adapter_key,
                            &provider,
                            &account_profile,
                            &model,
                            variant,
                            structured_endpoint,
                            provider_session_id,
                            required_mcps,
                            remote_extension_manifest,
                        )
                        .await;
                    match launched {
                        Ok(provider_run) => {
                            RelayPeerResponse::LeasedNativeProviderRunLaunched { provider_run }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::SendLeasedNativeProviderInput {
                    leased_agent_id,
                    provider_run_id,
                    attachment_id,
                    data_base64,
                } => {
                    let sent = router
                        .relay_send_leased_native_provider_input(
                            &leased_agent_id,
                            &provider_run_id,
                            &attachment_id,
                            &data_base64,
                        )
                        .await;
                    match sent {
                        Ok(byte_count) => {
                            RelayPeerResponse::LeasedNativeProviderInputSent { byte_count }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ResizeLeasedProviderTerminal {
                    leased_agent_id,
                    provider_run_id,
                    cols,
                    rows,
                } => {
                    let resized = router
                        .relay_resize_leased_provider_terminal(
                            &leased_agent_id,
                            &provider_run_id,
                            cols,
                            rows,
                        )
                        .await;
                    match resized {
                        Ok(()) => RelayPeerResponse::LeasedProviderTerminalResized {
                            provider_run_id,
                            cols,
                            rows,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::RoomTerminal {
                    leased_agent_id,
                    actor,
                    operation,
                } => match router
                    .relay_room_terminal(&leased_agent_id, actor, operation)
                    .await
                {
                    Ok(result) => RelayPeerResponse::RoomTerminal { result },
                    Err(error) => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(map_relay_error(&error)),
                        };
                    }
                },
                RelayPeerRequest::LeasedNativeProviderServer {
                    leased_agent_id,
                    operation,
                } => match router
                    .relay_native_provider_server(&leased_agent_id, operation)
                    .await
                {
                    Ok(result) => RelayPeerResponse::LeasedNativeProviderServer { result },
                    Err(error) => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(map_relay_error(&error)),
                        };
                    }
                },
                RelayPeerRequest::RunAgentCommand {
                    leased_agent_id,
                    actor,
                    operation,
                } => match router
                    .relay_agent_command(&leased_agent_id, actor, operation)
                    .await
                {
                    Ok(result) => RelayPeerResponse::RunAgentCommand { result },
                    Err(error) => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(map_relay_error(&error)),
                        };
                    }
                },
                RelayPeerRequest::SubmitLeasedPrompt {
                    leased_agent_id,
                    expected_profile,
                    provider_resume_state,
                    prompt,
                    hidden_system_context,
                    attachments,
                    workflow_context,
                    git_context,
                    required_mcps,
                    remote_extension_manifest,
                    native_skill_selections,
                } => {
                    let submitted = router
                        .relay_submit_leased_prompt(
                            &leased_agent_id,
                            expected_profile,
                            provider_resume_state,
                            &prompt,
                            &hidden_system_context,
                            attachments,
                            workflow_context,
                            git_context,
                            required_mcps,
                            remote_extension_manifest,
                            native_skill_selections,
                        )
                        .await;
                    match submitted {
                        // No projection push before this ACK. The home binds the run only
                        // when it processes the ACK and drops a Chariox run's snapshot
                        // that arrives first, yet the push would already mark the run and
                        // its output as projected. The home drains after the ACK instead.
                        Ok((provider_run_id, outcome)) => {
                            RelayPeerResponse::LeasedPromptSubmitted {
                                provider_run_id,
                                outcome,
                            }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::LeasedWatchedProcess {
                    leased_agent_id,
                    action,
                } => match router
                    .relay_leased_watched_process(&leased_agent_id, action)
                    .await
                {
                    Ok(receipt) => RelayPeerResponse::LeasedWatchedProcess { receipt },
                    Err(error) => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(map_relay_error(&error)),
                        }
                    }
                },
                RelayPeerRequest::GetLeasedPromptReceipt {
                    leased_agent_id,
                    home_prompt_id,
                } => match router
                    .relay_query_leased_prompt_receipt(&leased_agent_id, &home_prompt_id)
                    .await
                {
                    Ok(receipt) => RelayPeerResponse::LeasedPromptReceiptQueried { receipt },
                    Err(error) => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(map_relay_error(&error)),
                        };
                    }
                },
                RelayPeerRequest::ReconcileLeasedPromptReceipt {
                    leased_agent_id,
                    home_prompt_id,
                    execution_lease_id,
                } => match router
                    .relay_reconcile_leased_prompt_receipt(
                        &leased_agent_id,
                        &home_prompt_id,
                        &execution_lease_id,
                    )
                    .await
                {
                    Ok(receipt) => RelayPeerResponse::LeasedPromptReceiptQueried {
                        receipt: Some(receipt),
                    },
                    Err(error) => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(map_relay_error(&error)),
                        };
                    }
                },
                RelayPeerRequest::ReconcileLeasedPromptSteerReceipt {
                    leased_agent_id,
                    steer_id,
                    target_home_prompt_id,
                    worker_provider_run_id,
                    execution_lease_id,
                } => match router
                    .relay_reconcile_leased_prompt_steer_receipt(
                        &leased_agent_id,
                        &steer_id,
                        &target_home_prompt_id,
                        &worker_provider_run_id,
                        &execution_lease_id,
                    )
                    .await
                {
                    Ok(receipt) => RelayPeerResponse::LeasedPromptReceiptQueried {
                        receipt: Some(receipt),
                    },
                    Err(error) => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(map_relay_error(&error)),
                        };
                    }
                },
                RelayPeerRequest::UpdateLeasedSudo {
                    leased_agent_id,
                    home_prompt_id,
                    grant,
                } => match router
                    .runtime_state()
                    .update_relay_leased_sudo(&leased_agent_id, &home_prompt_id, grant)
                    .await
                {
                    Ok(()) => RelayPeerResponse::LeasedSudoUpdated,
                    Err(error) => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(map_relay_error(&error)),
                        };
                    }
                },
                RelayPeerRequest::SteerLeasedPrompt {
                    leased_agent_id,
                    steer_id,
                    target_home_prompt_id,
                    prompt,
                    hidden_system_context,
                    attachments,
                } => {
                    let steered = router
                        .relay_steer_leased_prompt(
                            &leased_agent_id,
                            &steer_id,
                            &target_home_prompt_id,
                            &prompt,
                            &hidden_system_context,
                            attachments,
                        )
                        .await;
                    match steered {
                        // The home's acknowledged projection drain delivers the steered output.
                        Ok((provider_run_id, replayed)) => RelayPeerResponse::LeasedPromptSteered {
                            provider_run_id,
                            steer_id,
                            replayed,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::GetLeasedTurnAccounting {
                    leased_agent_id,
                    home_prompt_id,
                    provider_run_id,
                    acknowledged_projection_sequence,
                } => {
                    let accounting = router
                        .runtime_state()
                        .with_app_side_effect_blocking(move |app| {
                            crate::app::RemoteLeaseRuntime::new(app).leased_turn_accounting(
                                &leased_agent_id,
                                &home_prompt_id,
                                &provider_run_id,
                                acknowledged_projection_sequence,
                            )
                        })
                        .await;
                    match accounting {
                        Ok(accounting) => {
                            RelayPeerResponse::LeasedTurnAccountingRead { accounting }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            }
                        }
                    }
                }
                RelayPeerRequest::DrainLeasedRuntimeProjection {
                    leased_agent_id,
                    provider_run_id,
                    pump_output,
                    acknowledged_projection_sequence,
                } => {
                    let drained = router
                        .relay_drain_leased_runtime_projection_authorized(
                            &leased_agent_id,
                            &provider_run_id,
                            pump_output,
                            true,
                            acknowledged_projection_sequence,
                        )
                        .await;
                    match drained {
                        Ok(drained) => RelayPeerResponse::LeasedRuntimeProjectionDrained {
                            projection_sequence: drained.as_ref().map(|drained| drained.sequence),
                            event: drained.map(|drained| drained.event),
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::CompleteLeasedPrompt {
                    leased_agent_id,
                    home_prompt_id,
                    worker_provider_run_id,
                } => {
                    let completion = router
                        .relay_complete_leased_prompt(
                            &leased_agent_id,
                            &home_prompt_id,
                            &worker_provider_run_id,
                        )
                        .await;
                    match completion {
                        Ok(completion) => {
                            let provider_run_id = router
                                .relay_leased_agent_provider_run_id(&leased_agent_id)
                                .await
                                .ok()
                                .flatten();
                            let provider_diagnostic =
                                if let Some(provider_run_id) = provider_run_id.as_deref() {
                                    router
                                        .relay_provider_run_terminal_diagnostic(provider_run_id)
                                        .await
                                        .ok()
                                        .flatten()
                                } else {
                                    None
                                };
                            let provider_termination =
                                if let Some(provider_run_id) = provider_run_id.as_deref() {
                                    router
                                        .relay_leased_agent_provider_termination(
                                            &leased_agent_id,
                                            provider_run_id,
                                        )
                                        .await
                                        .ok()
                                        .flatten()
                                } else {
                                    None
                                };
                            let (git_observations, workspace_live_sync_change) =
                                if let Some(provider_run_id) = provider_run_id.as_deref() {
                                    router
                                        .relay_observe_leased_git_after(
                                            &leased_agent_id,
                                            provider_run_id,
                                        )
                                        .await
                                        .unwrap_or_default()
                                } else {
                                    (Vec::new(), None)
                                };
                            RelayPeerResponse::LeasedPromptCompleted {
                                provider_run_id,
                                provider_diagnostic,
                                provider_termination,
                                git_observations,
                                workspace_live_sync_change,
                                completion,
                            }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ObserveLeasedGitAfter {
                    leased_agent_id,
                    provider_run_id,
                } => match router
                    .relay_observe_leased_git_after_authorized(&leased_agent_id, &provider_run_id)
                    .await
                {
                    Ok((git_observations, workspace_live_sync_change)) => {
                        RelayPeerResponse::LeasedGitObserved {
                            provider_run_id,
                            git_observations,
                            workspace_live_sync_change,
                        }
                    }
                    Err(error) => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(map_relay_error(&error)),
                        };
                    }
                },
                RelayPeerRequest::CancelLeasedPrompt {
                    leased_agent_id,
                    home_prompt_id,
                    worker_provider_run_id,
                } => {
                    let cancellation = router
                        .relay_cancel_leased_prompt(
                            &leased_agent_id,
                            &home_prompt_id,
                            &worker_provider_run_id,
                        )
                        .await;
                    match cancellation {
                        Ok(cancellation) => {
                            RelayPeerResponse::LeasedPromptCancelled { cancellation }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ForwardWorkflowRuntimeTool {
                    context,
                    tool_name,
                    arguments,
                } => {
                    let handled = router
                        .dispatch_forwarded_workflow_runtime_tool_call(
                            context,
                            tool_name,
                            arguments,
                            |result| {
                                router.with_forwarded_response_authority(|| {
                                    let outcome = encrypt_peer_response(
                                        &daemon_private_key,
                                        &requester_public_key,
                                        RelayPeerResponse::WorkflowRuntimeToolHandled { result },
                                    );
                                    if let Some(error) = outcome.error.as_ref() {
                                        return Err(DaemonError::RelayTransport {
                                            operation: "release forwarded workflow response",
                                            code: error.code.clone(),
                                            message: error.message.clone(),
                                            retryable: error.retryable,
                                        });
                                    }
                                    Ok(outcome)
                                })
                            },
                        )
                        .await;
                    return match handled {
                        Ok(outcome) => outcome,
                        Err(error) => RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(map_relay_error(&error)),
                        },
                    };
                }
                RelayPeerRequest::ForwardWorkspaceLiveSyncRuntimeTool {
                    context,
                    metadata,
                    tool_name,
                    arguments,
                    artifact_states,
                } => {
                    let handled = router
                        .dispatch_forwarded_workspace_live_sync_runtime_tool_call(
                            context,
                            metadata,
                            tool_name,
                            arguments,
                            artifact_states,
                        )
                        .await;
                    match handled {
                        Ok((result, final_artifact_states)) => {
                            RelayPeerResponse::WorkspaceLiveSyncRuntimeToolHandled {
                                result,
                                final_artifact_states,
                            }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::FinalizeWorkspaceLiveSyncRuntimeTool {
                    context,
                    metadata,
                    tool_name,
                    arguments,
                    initial_artifact_states,
                    final_artifact_states,
                } => {
                    let finalized = router
                        .finalize_forwarded_workspace_live_sync_runtime_tool_call(
                            context,
                            metadata,
                            tool_name,
                            arguments,
                            initial_artifact_states,
                            final_artifact_states,
                        )
                        .await;
                    match finalized {
                        Ok(()) => RelayPeerResponse::WorkspaceLiveSyncRuntimeToolFinalized,
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ForwardCapabilityRuntimeTool {
                    context,
                    tool_name,
                    arguments,
                } => {
                    let handled = router
                        .dispatch_forwarded_capability_runtime_tool_call(
                            context, tool_name, arguments,
                        )
                        .await;
                    match handled {
                        Ok((result, remote_extension_manifest)) => {
                            RelayPeerResponse::CapabilityRuntimeToolHandled {
                                result,
                                remote_extension_manifest,
                            }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ForwardMetaRuntimeTool {
                    context,
                    tool_name,
                    arguments,
                } => {
                    let handled = router
                        .dispatch_forwarded_meta_runtime_tool_call(context, tool_name, arguments)
                        .await;
                    match handled {
                        Ok(result) => RelayPeerResponse::MetaRuntimeToolHandled { result },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ForwardRoomBrowserRuntimeTool { context, call } => {
                    let handled = router
                        .dispatch_forwarded_room_browser_runtime_tool_call(
                            stable_peer_daemon_id(from_daemon_id),
                            context,
                            call,
                        )
                        .await;
                    match handled {
                        Ok(result) => RelayPeerResponse::RoomBrowserRuntimeToolHandled {
                            result:
                                crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolResult(
                                    result,
                                ),
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ForwardTerminalRuntimeTool { context, call } => {
                    let handled = router
                        .dispatch_forwarded_terminal_runtime_tool_call(
                            stable_peer_daemon_id(from_daemon_id),
                            context,
                            call,
                        )
                        .await;
                    match handled {
                        Ok(result) => RelayPeerResponse::TerminalRuntimeToolHandled {
                            result: crate::transport::relay_peer::RemoteTerminalRuntimeToolResult(
                                result,
                            ),
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::InvokeHomeExtensionTool {
                    context,
                    metadata,
                    tool,
                    arguments,
                } => {
                    let handled = router
                        .dispatch_forwarded_home_extension_tool_call(
                            context, metadata, tool, arguments,
                        )
                        .await;
                    match handled {
                        Ok(result) => RelayPeerResponse::HomeExtensionToolHandled { result },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::InvokeHomeMcpProxy {
                    context,
                    metadata,
                    name,
                    tool,
                    payload,
                } => {
                    let handled = router
                        .dispatch_forwarded_home_mcp_proxy_call(
                            context, metadata, name, tool, payload,
                        )
                        .await;
                    match handled {
                        Ok(response) => RelayPeerResponse::HomeMcpProxyHandled { response },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::CancelHomeExtensionInvocation { context, metadata } => {
                    let invocation_id = metadata.invocation_id.clone();
                    let cancelled = router
                        .cancel_forwarded_home_extension_invocation(context, metadata)
                        .await;
                    match cancelled {
                        Ok(cancelled) => RelayPeerResponse::HomeExtensionInvocationCancelled {
                            invocation_id,
                            cancelled,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::InvokeHomeCredentialTool {
                    context,
                    tool_name,
                    arguments,
                } => {
                    let handled = router
                        .dispatch_forwarded_home_credential_tool_call(context, tool_name, arguments)
                        .await;
                    match handled {
                        Ok(result) => RelayPeerResponse::HomeCredentialToolHandled { result },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ResolveHomeCredentialSecret {
                    context,
                    credential_id,
                    injection,
                } => {
                    let resolved = router
                        .resolve_forwarded_home_credential_secret(context, credential_id, injection)
                        .await;
                    match resolved {
                        Ok((credential_id, secret_input)) => {
                            RelayPeerResponse::HomeCredentialSecretResolved {
                                credential_id,
                                secret_input:
                                    crate::transport::relay_peer::RemoteCredentialSecretInput::new(
                                        secret_input,
                                    ),
                            }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::CaptureForHomeVault { context, capture } => {
                    match router
                        .handle_forwarded_home_vault_capture(context, capture)
                        .await
                    {
                        Ok(crate::runtime::state::HomeVaultCaptureAnswer::Prepared {
                            committed,
                        }) => RelayPeerResponse::HomeVaultCapturePrepared { committed },
                        Ok(crate::runtime::state::HomeVaultCaptureAnswer::Stored { result }) => {
                            RelayPeerResponse::HomeCredentialToolHandled { result }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ApplyWorkspaceLiveSyncChange { context, change } => {
                    let applied = router
                        .relay_apply_workspace_live_sync_change(context, change)
                        .await;
                    match applied {
                        Ok(target_result) => {
                            RelayPeerResponse::WorkspaceLiveSyncChangeApplied { target_result }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::UpdateNativeInteraction {
                    context,
                    interaction_id,
                    login,
                } => {
                    match router
                        .relay_update_native_interaction(
                            stable_peer_daemon_id(from_daemon_id),
                            context,
                            interaction_id,
                            login,
                        )
                        .await
                    {
                        Ok(()) => RelayPeerResponse::NativeInteractionUpdated {},
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            }
                        }
                    }
                }
                RelayPeerRequest::ForwardNativeTurnInteraction {
                    context,
                    interaction,
                } => {
                    let handled = router
                        .relay_forward_native_interaction(
                            stable_peer_daemon_id(from_daemon_id),
                            context,
                            interaction,
                        )
                        .await;
                    match handled {
                        Ok(resolution) => {
                            RelayPeerResponse::NativeInteractionResolved { resolution }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::EnsureRemoteSkillPackages {
                    execution_lease_id,
                    context,
                    packages,
                    manifest,
                    skill_names,
                } => {
                    let ensured = router
                        .relay_ensure_remote_skill_packages(
                            context.clone(),
                            execution_lease_id.clone(),
                            manifest.clone(),
                            packages,
                            skill_names,
                        )
                        .await;
                    match ensured {
                        Ok(materialized) => RelayPeerResponse::RemoteSkillPackagesEnsured {
                            execution_lease_id,
                            context,
                            manifest,
                            materialized,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                                display_event: None,
                            };
                        }
                    }
                }
                RelayPeerRequest::ReadLeasedSkillNativeInventory {
                    context,
                    catalog_revision,
                    refresh,
                    details_for,
                } => {
                    if context.home_kernel_id != stable_peer_daemon_id(from_daemon_id) {
                        return RelayRequestOutcome {
                            encrypted_response: None,
                            error: Some(relay_error(
                                "unauthorized",
                                "Skills inventory sender mismatch",
                                false,
                            )),
                            display_event: None,
                        };
                    }
                    match router
                        .relay_read_skill_native_inventory(
                            context,
                            catalog_revision,
                            refresh,
                            details_for,
                        )
                        .await
                    {
                        Ok((inventory, details)) => {
                            RelayPeerResponse::LeasedSkillNativeInventory { inventory, details }
                        }
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::EnsureRemoteProviderAccount {
                    context,
                    materialization,
                } => {
                    let ensured = router
                        .relay_ensure_remote_provider_account(context, materialization)
                        .await;
                    match ensured {
                        Ok(profile) => RelayPeerResponse::RemoteProviderAccountEnsured {
                            provider: profile.provider,
                            account_profile: profile.profile_id,
                        },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::CheckRemoteMcpAvailability {
                    context,
                    required_mcps,
                } => {
                    let checked = router
                        .relay_check_remote_mcp_availability(context, required_mcps)
                        .await;
                    match checked {
                        Ok(results) => RelayPeerResponse::RemoteMcpAvailabilityChecked { results },
                        Err(error) => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(map_relay_error(&error)),
                            };
                        }
                    }
                }
                RelayPeerRequest::ArmManagedContextImport {
                    plan,
                    target_environment_id,
                    destination,
                    target_kernel_id,
                    target_key_thumbprint,
                    capability,
                    archive_sha256,
                    archive_size_bytes,
                } => {
                    let (identity, source_kernel_id) = managed_context_caller
                        .clone()
                        .expect("managed context caller checked before dispatch");
                    let result = router
                        .relay_arm_managed_context_import_with_home_caller(
                            crate::runtime::router::RelayManagedContextArmRequest {
                                identity,
                                source_kernel_id,
                                plan,
                                target_environment_id,
                                destination,
                                target_kernel_id,
                                target_key_thumbprint,
                                capability: capability.into_inner(),
                                archive_sha256,
                                archive_size_bytes,
                            },
                            disposable_home_caller.as_ref(),
                        )
                        .await;
                    match result {
                        Ok(response) => response,
                        Err(error) => managed_context_failure_response(&error),
                    }
                }
                RelayPeerRequest::BeginManagedContextImport {
                    transfer_id,
                    capability,
                } => {
                    let (identity, source_kernel_id) = managed_context_caller
                        .clone()
                        .expect("managed context caller checked before dispatch");
                    let result = router
                        .relay_begin_managed_context_import_with_home_caller(
                            identity,
                            source_kernel_id,
                            transfer_id,
                            capability.into_inner(),
                            disposable_home_caller.as_ref(),
                        )
                        .await;
                    match result {
                        Ok(response) => response,
                        Err(error) => managed_context_failure_response(&error),
                    }
                }
                RelayPeerRequest::UploadManagedContextChunk {
                    transfer_id,
                    capability,
                    offset,
                    data_base64,
                    chunk_sha256,
                } => {
                    const MAX_ENCODED_CHUNK_BYTES: usize =
                        crate::managed_context::transfer::MAX_TRANSFER_CHUNK_BYTES.div_ceil(3) * 4;
                    let data_base64 = data_base64.into_inner();
                    let bytes = if data_base64.len() > MAX_ENCODED_CHUNK_BYTES {
                        None
                    } else {
                        match base64::engine::general_purpose::STANDARD.decode(data_base64) {
                    Ok(bytes)
                        if !bytes.is_empty()
                            && bytes.len()
                                <= crate::managed_context::transfer::MAX_TRANSFER_CHUNK_BYTES =>
                    {
                        Some(bytes)
                    }
                    _ => None,
                }
                    };
                    let Some(bytes) = bytes else {
                        return encrypt_peer_response(
                            &daemon_private_key,
                            &requester_public_key,
                            RelayPeerResponse::ManagedContextImportFailed {
                                code: "invalid_request".to_string(),
                                retryable: false,
                            },
                        );
                    };
                    let (identity, source_kernel_id) = managed_context_caller
                        .clone()
                        .expect("managed context caller checked before dispatch");
                    let result = router
                        .relay_upload_managed_context_chunk_with_home_caller(
                            crate::runtime::router::RelayManagedContextChunkRequest {
                                identity,
                                source_kernel_id,
                                transfer_id,
                                capability: capability.into_inner(),
                                offset,
                                bytes,
                                chunk_sha256,
                            },
                            disposable_home_caller.as_ref(),
                        )
                        .await;
                    match result {
                        Ok(response) => response,
                        Err(error) => managed_context_failure_response(&error),
                    }
                }
                RelayPeerRequest::FinalizeManagedContextImport {
                    transfer_id,
                    capability,
                } => {
                    let (identity, source_kernel_id) = managed_context_caller
                        .clone()
                        .expect("managed context caller checked before dispatch");
                    let result = router
                        .relay_finalize_managed_context_import_with_home_caller(
                            identity,
                            source_kernel_id,
                            transfer_id,
                            capability.into_inner(),
                            disposable_home_caller.as_ref(),
                        )
                        .await;
                    match result {
                        Ok(response) => response,
                        Err(error) => managed_context_failure_response(&error),
                    }
                }
                RelayPeerRequest::GetManagedContextImportStatus {
                    transfer_id,
                    capability,
                } => {
                    let (identity, source_kernel_id) = managed_context_caller
                        .clone()
                        .expect("managed context caller checked before dispatch");
                    let result = router
                        .relay_get_managed_context_import_status_with_home_caller(
                            identity,
                            source_kernel_id,
                            transfer_id,
                            capability.into_inner(),
                            disposable_home_caller.as_ref(),
                        )
                        .await;
                    match result {
                        Ok(response) => response,
                        Err(error) => managed_context_failure_response(&error),
                    }
                }
                RelayPeerRequest::PeerDirectConnect { .. }
                | RelayPeerRequest::PeerDirectRenew { .. } => {
                    unreachable!("peer direct signaling is handled before main dispatch")
                }
            };
            match router.with_forwarded_response_authority(|| {
                Ok(encrypt_peer_response(
                    &daemon_private_key,
                    &requester_public_key,
                    response,
                ))
            }) {
                Ok(outcome) => outcome,
                Err(error) => RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(map_relay_error(&error)),
                },
            }
        })
        .await
}

#[cfg(test)]
#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing send_authenticated_peer_request_for_test operation signature and explicit context arguments"
)]
pub(crate) async fn send_authenticated_peer_request_for_test(
    router: &Arc<CommandRouter>,
    state: &Arc<RwLock<RelayClientState>>,
    from_daemon_id: &str,
    caller_identity: RelayCallerIdentity,
    source_private_key: &str,
    target_public_key: &str,
    request: RelayPeerRequest,
) -> Result<RelayPeerResponse, RelayError> {
    let plaintext = serde_json::to_vec(&request)
        .map_err(|error| relay_error("test_peer_request_failed", &error.to_string(), false))?;
    let encrypted_request =
        relay_crypto::encrypt_payload_for_peer(source_private_key, target_public_key, &plaintext)
            .map_err(|error| relay_error("test_peer_request_failed", &error.to_string(), false))?;
    let outcome = handle_daemon_peer_request(
        router,
        state,
        from_daemon_id,
        Some(caller_identity),
        encrypted_request,
    )
    .await;
    if let Some(error) = outcome.error {
        return Err(error);
    }
    let encrypted_response = outcome.encrypted_response.ok_or_else(|| {
        relay_error(
            "test_peer_request_failed",
            "peer returned no encrypted response",
            false,
        )
    })?;
    let decrypted =
        relay_crypto::decrypt_payload_for_private_key(source_private_key, &encrypted_response)
            .map_err(|error| relay_error("test_peer_request_failed", &error.to_string(), false))?;
    crate::transport::relay_peer::open_peer_plaintext(&decrypted.plaintext)
        .map_err(|error| relay_error("test_peer_request_failed", &error.to_string(), false))
}

fn managed_context_failure_response(error: &crate::error::DaemonError) -> RelayPeerResponse {
    let projected = map_relay_error(error);
    RelayPeerResponse::ManagedContextImportFailed {
        code: projected.code,
        retryable: projected.retryable,
    }
}

fn managed_slice_token_failure_response(error: &crate::error::DaemonError) -> RelayPeerResponse {
    let projected = map_relay_error(error);
    RelayPeerResponse::ManagedSliceRelayTokenFailed {
        code: projected.code,
        retryable: projected.retryable,
    }
}

fn managed_context_failure_from_relay(
    error: &chariox_relay::protocol::RelayError,
) -> RelayPeerResponse {
    RelayPeerResponse::ManagedContextImportFailed {
        code: error.code.clone(),
        retryable: error.retryable,
    }
}

fn encrypt_peer_response(
    daemon_private_key: &str,
    requester_public_key: &str,
    response: RelayPeerResponse,
) -> RelayRequestOutcome {
    let plaintext = match crate::transport::relay_peer::seal_peer_plaintext(&response) {
        Ok(bytes) => bytes,
        Err(error) => {
            return RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(relay_error(
                    "relay_request_failed",
                    &format!("failed to serialize relay peer response: {error}"),
                    false,
                )),
            };
        }
    };
    match relay_crypto::encrypt_payload_for_peer(
        daemon_private_key,
        requester_public_key,
        &plaintext,
    ) {
        Ok(encrypted_response) => RelayRequestOutcome {
            display_event: None,
            encrypted_response: Some(encrypted_response),
            error: None,
        },
        Err(error) => RelayRequestOutcome {
            display_event: None,
            encrypted_response: None,
            error: Some(relay_error(
                "relay_request_failed",
                &format!("failed to encrypt relay peer response: {error}"),
                false,
            )),
        },
    }
}

fn stable_peer_daemon_id(from_daemon_id: &str) -> &str {
    from_daemon_id
        .split_once(":peer-tmp:daemon-peer-tmp-")
        .map_or(from_daemon_id, |(daemon_id, _)| daemon_id)
}

fn authenticated_lease_worker_caller(
    router: &CommandRouter,
    from_daemon_id: &str,
    identity: Option<&RelayCallerIdentity>,
    encrypted_request: &EncryptedRelayPayload,
) -> Result<crate::app::LeaseCallerBinding, chariox_relay::protocol::RelayError> {
    let identity = require_bound_daemon_sender(identity, encrypted_request)?;
    if identity.subject_kind != chariox_relay::auth::RelaySubjectKind::Machine {
        return Err(relay_error(
            "unauthorized",
            "execution lease caller must use an authenticated machine identity",
            false,
        ));
    }
    let home_kernel_id = canonical_peer_daemon_id(from_daemon_id).ok_or_else(|| {
        relay_error(
            "unauthorized",
            "execution lease caller has an invalid peer daemon identity",
            false,
        )
    })?;
    let owner_user_id = identity.user_id.as_deref().ok_or_else(|| {
        relay_error(
            "unauthorized",
            "execution lease caller has no authenticated user",
            false,
        )
    })?;
    let public_key_thumbprint = identity.public_key_thumbprint.as_deref().ok_or_else(|| {
        relay_error(
            "unauthorized",
            "execution lease caller has no authenticated sender key",
            false,
        )
    })?;
    let Some((worker_realm_id, worker_user_id)) = router.lease_worker_enrollment() else {
        return Err(relay_error(
            "unauthorized",
            "remote lease worker has no Cloud relay enrollment",
            false,
        ));
    };
    if home_kernel_id.trim().is_empty()
        || identity.realm_id != worker_realm_id
        || owner_user_id != worker_user_id
    {
        return Err(relay_error(
            "unauthorized",
            "execution lease caller does not match worker enrollment",
            false,
        ));
    }
    if let Some(home) = router.lease_worker_selected_home() {
        if !selected_home_matches(
            &home,
            home_kernel_id,
            &identity.realm_id,
            owner_user_id,
            public_key_thumbprint,
        ) {
            return Err(relay_error(
                "unauthorized",
                "execution lease caller does not match the selected home",
                false,
            ));
        }
    }
    Ok(crate::app::LeaseCallerBinding {
        home_kernel_id: home_kernel_id.to_string(),
        authenticated_machine_id: identity.subject.clone(),
        owner_user_id: owner_user_id.to_string(),
        realm_id: identity.realm_id.clone(),
        public_key_thumbprint: public_key_thumbprint.to_string(),
    })
}

fn ordinary_lease_caller(
    from_daemon_id: &str,
    identity: Option<&RelayCallerIdentity>,
    encrypted_request: &EncryptedRelayPayload,
) -> Result<crate::app::LeaseCallerBinding, RelayError> {
    if identity.is_some_and(|identity| {
        !matches!(
            identity.subject_kind,
            chariox_relay::auth::RelaySubjectKind::Kernel
                | chariox_relay::auth::RelaySubjectKind::Machine
        )
    }) {
        return Err(relay_error(
            "unauthorized",
            "execution lease caller must identify a kernel or machine",
            false,
        ));
    }
    let home_kernel_id = canonical_peer_daemon_id(from_daemon_id).ok_or_else(|| {
        relay_error(
            "unauthorized",
            "execution lease caller has an invalid peer daemon identity",
            false,
        )
    })?;
    let key_thumbprint = crate::runtime::terminal_pairings::public_key_thumbprint(
        &encrypted_request.sender_public_key,
    );
    // Legacy shared-token relays have no scoped caller identity. The encrypted
    // sender key and registered daemon ID still bind every lease operation to
    // the same home; scoped identities additionally bind their account/realm.
    Ok(crate::app::LeaseCallerBinding {
        home_kernel_id: home_kernel_id.to_string(),
        authenticated_machine_id: identity
            .map(|identity| identity.subject.clone())
            .unwrap_or_else(|| home_kernel_id.to_string()),
        owner_user_id: identity
            .and_then(|identity| identity.user_id.clone())
            .unwrap_or_default(),
        realm_id: identity
            .map(|identity| identity.realm_id.clone())
            .unwrap_or_default(),
        public_key_thumbprint: key_thumbprint,
    })
}

enum LeaseResource<'a> {
    ExecutionLease(&'a str),
    LeasedAgent(&'a str),
}

fn selected_home_matches(
    home: &crate::config::LeaseWorkerHomeCaller,
    kernel_id: &str,
    realm_id: &str,
    user_id: &str,
    key_thumbprint: &str,
) -> bool {
    home.kernel_id == kernel_id
        && home.realm_id == realm_id
        && home.user_id == user_id
        && crate::runtime::terminal_pairings::public_key_thumbprint(&home.relay_public_key)
            == key_thumbprint
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod selected_home_tests {
    use super::*;

    #[test]
    fn selected_home_requires_every_authenticated_identity_field() {
        let home = crate::config::LeaseWorkerHomeCaller {
            kernel_id: "home".into(),
            realm_id: "realm".into(),
            user_id: "owner".into(),
            relay_public_key: "home-key".into(),
        };
        let thumbprint = crate::runtime::terminal_pairings::public_key_thumbprint("home-key");
        assert!(selected_home_matches(
            &home,
            "home",
            "realm",
            "owner",
            &thumbprint
        ));
        for field in 0..4 {
            let mut actual = ["home", "realm", "owner", thumbprint.as_str()];
            actual[field] = "different";
            assert!(!selected_home_matches(
                &home, actual[0], actual[1], actual[2], actual[3]
            ));
        }
    }
}

fn lease_resource(request: &RelayPeerRequest) -> Option<LeaseResource<'_>> {
    match request {
        RelayPeerRequest::AgentMove { request } => {
            request.leased_agent_id().map(LeaseResource::LeasedAgent)
        }
        RelayPeerRequest::DestroyExecutionLease { lease_id }
        | RelayPeerRequest::SpawnLeasedAgent { lease_id, .. } => {
            Some(LeaseResource::ExecutionLease(lease_id))
        }
        RelayPeerRequest::SetLeasedComputerGrant {
            leased_agent_id, ..
        }
        | RelayPeerRequest::DestroyLeasedAgent { leased_agent_id }
        | RelayPeerRequest::UpdateLeasedAgentConfig {
            leased_agent_id, ..
        }
        | RelayPeerRequest::UpdateLeasedAgentProfile {
            leased_agent_id, ..
        }
        | RelayPeerRequest::UpdateLeasedAgentMetaMode {
            leased_agent_id, ..
        }
        | RelayPeerRequest::ReadLeasedAgentFile {
            leased_agent_id, ..
        }
        | RelayPeerRequest::WriteLeasedAgentFile {
            leased_agent_id, ..
        }
        | RelayPeerRequest::DiscardLeasedAgentFile {
            leased_agent_id, ..
        }
        | RelayPeerRequest::UpdateLeasedAgentRemoteExtensionManifest {
            leased_agent_id, ..
        }
        | RelayPeerRequest::SetLeasedAgentDeadline {
            leased_agent_id, ..
        }
        | RelayPeerRequest::LaunchLeasedNativeProviderRun {
            leased_agent_id, ..
        }
        | RelayPeerRequest::SendLeasedNativeProviderInput {
            leased_agent_id, ..
        }
        | RelayPeerRequest::ResizeLeasedProviderTerminal {
            leased_agent_id, ..
        }
        | RelayPeerRequest::RoomTerminal {
            leased_agent_id, ..
        }
        | RelayPeerRequest::LeasedNativeProviderServer {
            leased_agent_id, ..
        }
        | RelayPeerRequest::RunAgentCommand {
            leased_agent_id, ..
        }
        | RelayPeerRequest::SubmitLeasedPrompt {
            leased_agent_id, ..
        }
        | RelayPeerRequest::LeasedWatchedProcess {
            leased_agent_id, ..
        }
        | RelayPeerRequest::GetLeasedTurnAccounting {
            leased_agent_id, ..
        }
        | RelayPeerRequest::GetLeasedPromptReceipt {
            leased_agent_id, ..
        }
        | RelayPeerRequest::ReconcileLeasedPromptReceipt {
            leased_agent_id, ..
        }
        | RelayPeerRequest::UpdateLeasedSudo {
            leased_agent_id, ..
        }
        | RelayPeerRequest::ReconcileLeasedPromptSteerReceipt {
            leased_agent_id, ..
        }
        | RelayPeerRequest::SteerLeasedPrompt {
            leased_agent_id, ..
        }
        | RelayPeerRequest::DrainLeasedRuntimeProjection {
            leased_agent_id, ..
        }
        | RelayPeerRequest::CompleteLeasedPrompt {
            leased_agent_id, ..
        }
        | RelayPeerRequest::ObserveLeasedGitAfter {
            leased_agent_id, ..
        }
        | RelayPeerRequest::CancelLeasedPrompt {
            leased_agent_id, ..
        } => Some(LeaseResource::LeasedAgent(leased_agent_id)),
        RelayPeerRequest::EnsureRemoteSkillPackages { context, .. }
        | RelayPeerRequest::ReadLeasedSkillNativeInventory { context, .. } => {
            Some(LeaseResource::LeasedAgent(&context.leased_agent_id))
        }
        RelayPeerRequest::CheckRemoteMcpAvailability { context, .. } => {
            Some(LeaseResource::LeasedAgent(&context.leased_agent_id))
        }
        RelayPeerRequest::EnsureRemoteProviderAccount { context, .. } => {
            Some(LeaseResource::ExecutionLease(&context.execution_lease_id))
        }
        _ => None,
    }
}

fn lease_worker_peer_request_allowed(request: &RelayPeerRequest) -> bool {
    matches!(
        request,
        RelayPeerRequest::Ping { .. }
            | RelayPeerRequest::CreateExecutionLease { .. }
            | RelayPeerRequest::AgentMove { .. }
    ) || lease_resource(request).is_some()
        || project_environment_setup_request(request)
}

/// Starting, watching and stopping a Setup run is how the selected home prepares its worker.
fn project_environment_setup_request(request: &RelayPeerRequest) -> bool {
    matches!(
        request,
        RelayPeerRequest::RunProjectEnvironmentSetup { .. }
            | RelayPeerRequest::GetProjectEnvironmentOperation { .. }
            | RelayPeerRequest::CancelProjectEnvironmentOperation { .. }
    )
}

/// Files on this machine that another kernel of the same owner asks for.
fn machine_file_request(request: &RelayPeerRequest) -> bool {
    matches!(
        request,
        RelayPeerRequest::WatchMachineFiles { .. }
            | RelayPeerRequest::UnwatchMachineFiles { .. }
            | RelayPeerRequest::MachineFilesChanged { .. }
            | RelayPeerRequest::StatMachinePath { .. }
            | RelayPeerRequest::ListMachineDirectory { .. }
            | RelayPeerRequest::ReadMachineFile { .. }
            | RelayPeerRequest::DeleteMachinePath { .. }
            | RelayPeerRequest::TrashMachineFiles { .. }
            | RelayPeerRequest::RestoreMachineTrash { .. }
            | RelayPeerRequest::StartFileTransfer { .. }
            | RelayPeerRequest::GetFileTransfer { .. }
            | RelayPeerRequest::CancelFileTransfer { .. }
            | RelayPeerRequest::JoinFolderSyncPeer { .. }
            | RelayPeerRequest::GetFolderSyncManifest { .. }
            | RelayPeerRequest::FolderSyncNotify { .. }
    )
}

/// The person's contacts, which only the kernels of the same owner exchange: no slice and no leased worker.
fn contacts_request(request: &RelayPeerRequest) -> bool {
    matches!(
        request,
        RelayPeerRequest::ReadContactChanges { .. }
            | RelayPeerRequest::ContactsChanged { .. }
            | RelayPeerRequest::ReadContactPhoto { .. }
    )
}

fn peer_agent_request(request: &RelayPeerRequest) -> bool {
    matches!(
        request,
        RelayPeerRequest::PeerAgentMessage { .. }
            | RelayPeerRequest::PeerAppMessage { .. }
            | RelayPeerRequest::PeerAgentCancel { .. }
            | RelayPeerRequest::SetWorkflowResponsible { .. }
            | RelayPeerRequest::ApplyWorkflowResponsible { .. }
            | RelayPeerRequest::SubscribePeerAgent { .. }
            | RelayPeerRequest::UnsubscribePeerAgent { .. }
            | RelayPeerRequest::SpawnRoomPeer { .. }
            | RelayPeerRequest::DeleteRoomPeer { .. }
            | RelayPeerRequest::StartRoomWorkflow { .. }
            | RelayPeerRequest::DeliverPeerAgentOutcome { .. }
    )
}

/// A peer request's stamp must name the kernel the authenticated link comes from.
fn peer_agent_stamp_matches(request: &RelayPeerRequest, from_daemon_id: &str) -> bool {
    let stamped = match request {
        RelayPeerRequest::PeerAgentMessage { sender, .. }
        | RelayPeerRequest::PeerAgentCancel { sender, .. }
        | RelayPeerRequest::SubscribePeerAgent { sender, .. }
        | RelayPeerRequest::SetWorkflowResponsible { sender, .. }
        | RelayPeerRequest::SpawnRoomPeer { sender, .. }
        | RelayPeerRequest::DeleteRoomPeer { sender, .. }
        | RelayPeerRequest::StartRoomWorkflow { sender, .. } => sender.kernel_id.as_str(),
        RelayPeerRequest::PeerAppMessage { sender, .. } => sender.kernel_id.as_str(),
        RelayPeerRequest::ApplyWorkflowResponsible { workflow, .. } => workflow.kernel_id.as_str(),
        RelayPeerRequest::DeliverPeerAgentOutcome {
            outcome:
                crate::transport::relay_peer::PeerAgentOutcome::Event { source, .. }
                | crate::transport::relay_peer::PeerAgentOutcome::Reply { source, .. },
            ..
        } => source.kernel_id.as_str(),
        RelayPeerRequest::UnsubscribePeerAgent { .. } => return true,
        _ => return false,
    };
    stamped == stable_peer_daemon_id(from_daemon_id)
}

fn project_environment_request(request: &RelayPeerRequest) -> bool {
    project_environment_setup_request(request)
        || matches!(
            request,
            RelayPeerRequest::ReadProjectEnvironment { .. }
                | RelayPeerRequest::PullProjectEnvironmentSecret { .. }
                | RelayPeerRequest::PullProjectEnvironmentFile { .. }
                | RelayPeerRequest::PullProjectEnvironmentRegistration { .. }
        )
}

fn scoped_unbound_kernel_subject(identity: Option<&RelayCallerIdentity>) -> Option<String> {
    identity
        .filter(|identity| {
            identity.subject_kind == chariox_relay::auth::RelaySubjectKind::Kernel
                && identity.public_key_thumbprint.is_none()
                && identity.token_id.is_some()
                && identity.expires_at_ms > crate::session::unix_epoch_ms()
        })
        .map(|identity| identity.subject.clone())
}

fn managed_context_request(request: &RelayPeerRequest) -> bool {
    matches!(
        request,
        RelayPeerRequest::ArmManagedContextImport { .. }
            | RelayPeerRequest::BeginManagedContextImport { .. }
            | RelayPeerRequest::UploadManagedContextChunk { .. }
            | RelayPeerRequest::FinalizeManagedContextImport { .. }
            | RelayPeerRequest::GetManagedContextImportStatus { .. }
    )
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    mod agent_move;
    mod environment_setup_worker;
    mod file_slice_wire;
    mod replay_list;
    mod signed_slice;

    use super::*;

    use base64::Engine;
    use chariox_relay::auth::RelaySubjectKind;
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use tokio::sync::Mutex;

    use crate::app::RemoteLeaseRuntime;
    use crate::config::PersistedCloudRelayProfile;
    use crate::error::DaemonError;
    use crate::managed_bootstrap::{ConfirmedManagedKernelRegistration, ManagedKernelContextPlan};
    use crate::managed_context::development::{
        export_development_context, DevelopmentContextExportRequest, DevelopmentRepositoryRole,
        DevelopmentRepositorySelection,
    };
    use crate::managed_context::kernel::{
        KernelContextCompatibility, KernelContextPayload, KernelContextSnapshot,
    };
    use crate::managed_context::package::{
        apply_managed_context_package, export_managed_context_package,
        ManagedContextPackageApplicationRequest, ManagedContextPackageBinding,
        ManagedContextPackageDevelopment, ManagedContextPackageExportRequest,
        ManagedContextPackageKernel, ManagedContextPackageProviderAccounts,
    };

    #[test]
    fn mp11_leased_computer_set_requires_exact_lease_caller() {
        let request = RelayPeerRequest::SetLeasedComputerGrant {
            leased_agent_id: "leased".into(),
            epoch: "epoch".into(),
            grant: None,
        };
        assert!(matches!(
            lease_resource(&request),
            Some(LeaseResource::LeasedAgent("leased"))
        ));
        assert!(lease_worker_peer_request_allowed(&request));
    }
    #[test]
    fn mp11_leased_computer_check_rejects_unrelated_verified_peer() {
        std::thread::Builder::new()
            .name("mp11-leased-computer-peer".into())
            .stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(mp11_unrelated_forwarded_peer("computer"));
            })
            .unwrap()
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    }

    #[tokio::test]
    async fn mp11_forwarded_requests_reject_an_unrelated_verified_peer() {
        eprintln!("case mp11_forwarded_capability_rejects_unrelated_verified_peer");
        mp11_unrelated_forwarded_peer("capability").await;
        eprintln!("case mp11_forwarded_credential_rejects_unrelated_verified_peer");
        mp11_unrelated_forwarded_peer("credential").await;
        eprintln!("case forwarded_vault_capture_rejects_unrelated_verified_peer");
        mp11_unrelated_forwarded_peer("vault-capture").await;
        eprintln!("case mp11_forwarded_meta_rejects_unrelated_verified_peer");
        mp11_unrelated_forwarded_peer("meta").await;
        eprintln!("case mp11_forwarded_live_sync_rejects_unrelated_verified_peer");
        mp11_unrelated_forwarded_peer("live-sync").await;
    }

    async fn mp11_unrelated_forwarded_peer(kind: &str) {
        let home = DaemonConfig::for_tests();
        let attacker = DaemonConfig::for_tests();
        let mut app = crate::app::DaemonApp::bootstrap(home.clone()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "mp11-forwarded",
                "mp11-forwarded",
            ))
            .unwrap();
        app.agents()
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "victim-worker".into(),
                    worker_machine_id: "victim-machine".into(),
                    execution_lease_id: "victim-lease".into(),
                    leased_agent_id: "victim-leased-agent".into(),
                    active_worker_provider_run_id: Some("victim-run".into()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(RELAY_PEER_PROTOCOL_VERSION),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
        let request = if kind == "computer" {
            RelayPeerRequest::CheckLeasedComputerGrant {
                context: crate::transport::relay_peer::RemoteExtensionInvocationContext {
                    home_kernel_id: home.daemon_id.clone(),
                    home_session_id: session.id().into(),
                    home_agent_id: agent.id().into(),
                    leased_agent_id: "victim-leased-agent".into(),
                    worker_kernel_id: Some("victim-worker".into()),
                    worker_machine_id: Some("victim-machine".into()),
                    worker_provider_run_id: "victim-run".into(),
                },
                epoch: "epoch".into(),
            }
        } else if kind == "vault-capture" {
            RelayPeerRequest::CaptureForHomeVault {
                context: crate::transport::relay_peer::RemoteExtensionInvocationContext {
                    home_kernel_id: home.daemon_id.clone(),
                    home_session_id: session.id().into(),
                    home_agent_id: agent.id().into(),
                    leased_agent_id: "victim-leased-agent".into(),
                    worker_kernel_id: Some("victim-worker".into()),
                    worker_machine_id: Some("victim-machine".into()),
                    worker_provider_run_id: "victim-run".into(),
                },
                capture: crate::transport::relay_peer::HomeVaultCapture::Prepare {
                    request_id: "victim-capture".into(),
                    host: "example.com".into(),
                    use_binding: crate::config::VaultUseBinding {
                        target: crate::config::VaultUseTarget::CommandEnvironment {
                            name: "TOKEN".into(),
                            origin: "https://example.com".into(),
                        },
                        extra_targets: Vec::new(),
                        value_kind: crate::config::VaultValueKind::Secret,
                    },
                    env_uses: Vec::new(),
                },
            }
        } else if kind == "credential" {
            RelayPeerRequest::ResolveHomeCredentialSecret {
                context: crate::transport::relay_peer::RemoteExtensionInvocationContext {
                    home_kernel_id: home.daemon_id.clone(),
                    home_session_id: session.id().into(),
                    home_agent_id: agent.id().into(),
                    leased_agent_id: "victim-leased-agent".into(),
                    worker_kernel_id: Some("victim-worker".into()),
                    worker_machine_id: Some("victim-machine".into()),
                    worker_provider_run_id: "victim-run".into(),
                },
                credential_id: "mp11-not-registered".into(),
                injection: crate::transport::relay_peer::RemoteCredentialSecretInjection::Pty,
            }
        } else {
            let context = crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext {
                home_kernel_id: home.daemon_id.clone(),
                home_session_id: session.id().into(),
                home_agent_id: agent.id().into(),
                home_prompt_id: None,
                leased_agent_id: "victim-leased-agent".into(),
                worker_kernel_id: "victim-worker".into(),
                worker_machine_id: "victim-machine".into(),
                worker_provider_run_id: "victim-run".into(),
                worker_worktree_path: "mp11-forwarded".into(),
                worker_workspace_identity: crate::io::WorkspaceIdentity::local("mp11-forwarded"),
            };
            match kind {
                "meta" => RelayPeerRequest::ForwardMetaRuntimeTool {
                    context,
                    tool_name: "meta.list_agents".into(),
                    arguments: serde_json::json!({}),
                },
                "live-sync" => RelayPeerRequest::ForwardWorkspaceLiveSyncRuntimeTool {
                    context,
                    metadata:
                        crate::transport::relay_peer::RemoteWorkspaceLiveSyncInvocationMetadata::new(
                            "victim-run",
                            crate::transport::runtime_tools::READ_ARTIFACT_TOOL,
                            None,
                        ),
                    tool_name: crate::transport::runtime_tools::READ_ARTIFACT_TOOL.into(),
                    arguments: serde_json::json!({"path":"ignored"}),
                    artifact_states: vec![],
                },
                _ => RelayPeerRequest::ForwardCapabilityRuntimeTool {
                    context,
                    tool_name: crate::transport::runtime_tools::LIST_SESSION_AGENTS_TOOL.into(),
                    arguments: serde_json::json!({}),
                },
            }
        };
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            4,
        ));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let identity = scoped_machine_identity(
            "unrelated-attacker",
            Some(crate::runtime::terminal_pairings::public_key_thumbprint(
                &attacker.relay_public_key,
            )),
        );
        let response = send_authenticated_peer_request_for_test(
            &router,
            &state,
            "unrelated-attacker",
            identity,
            &attacker.relay_private_key,
            &home.relay_public_key,
            request,
        )
        .await;
        assert!(
            matches!(response, Err(error) if error.code == "unauthorized"),
            "unrelated peer reached forwarded home dispatch"
        );
    }

    #[tokio::test]
    async fn forwarded_home_credential_replay_denied_after_worker_binding_removed() {
        let home = DaemonConfig::for_tests();
        let worker = DaemonConfig::for_tests();
        let mut app = crate::app::DaemonApp::bootstrap(home.clone()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "replay-cred",
                "replay-cred",
            ))
            .unwrap();
        let agent_id = agent.id().to_string();
        app.agents()
            .bind_remote_execution(
                &agent_id,
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: worker.daemon_id.clone(),
                    worker_machine_id: "worker-machine".into(),
                    execution_lease_id: "lease-1".into(),
                    leased_agent_id: "leased-agent-1".into(),
                    active_worker_provider_run_id: Some("worker-run-1".into()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(RELAY_PEER_PROTOCOL_VERSION),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
        let request = RelayPeerRequest::ResolveHomeCredentialSecret {
            context: crate::transport::relay_peer::RemoteExtensionInvocationContext {
                home_kernel_id: home.daemon_id.clone(),
                home_session_id: session.id().into(),
                home_agent_id: agent_id.clone(),
                leased_agent_id: "leased-agent-1".into(),
                worker_kernel_id: Some(worker.daemon_id.clone()),
                worker_machine_id: Some("worker-machine".into()),
                worker_provider_run_id: "worker-run-1".into(),
            },
            credential_id: "not-registered-cred".into(),
            injection: crate::transport::relay_peer::RemoteCredentialSecretInjection::Pty,
        };
        let app_handle = Arc::new(Mutex::new(app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::clone(&app_handle),
            4,
        ));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let identity = scoped_machine_identity(
            &worker.daemon_id,
            Some(crate::runtime::terminal_pairings::public_key_thumbprint(
                &worker.relay_public_key,
            )),
        );
        let plaintext = serde_json::to_vec(&request).unwrap();
        let encrypted_request = relay_crypto::encrypt_payload_for_peer(
            &worker.relay_private_key,
            &home.relay_public_key,
            &plaintext,
        )
        .unwrap();

        // Seed the dedup cache with an encrypted HomeCredentialSecretResolved reply
        // under the exact dedup key for this request (simulating a prior authorized run).
        let dedup_key = super::super::peer_replay::PeerReplayKey::new(
            stable_peer_daemon_id(&worker.daemon_id),
            &encrypted_request,
        );
        let cached_secret = encrypt_peer_response(
            &home.relay_private_key,
            &worker.relay_public_key,
            RelayPeerResponse::HomeCredentialSecretResolved {
                credential_id: "not-registered-cred".into(),
                secret_input: crate::transport::relay_peer::RemoteCredentialSecretInput::new(
                    "synthetic-secret-value".into(),
                ),
            },
        );
        let _ = state
            .read()
            .await
            .peer_direct
            .dedup_run_checked(dedup_key, || async { Ok(()) }, || async { cached_secret })
            .await;

        // While the worker binding is active, the cache hit passes forwarded home
        // authorization and returns the cached encrypted credential response.
        let while_bound = handle_daemon_peer_request(
            &router,
            &state,
            &worker.daemon_id,
            Some(identity.clone()),
            encrypted_request.clone(),
        )
        .await;
        assert!(
            while_bound.error.is_none() && while_bound.encrypted_response.is_some(),
            "bound worker should pass forwarded home authorization on cache hit: {:?}",
            while_bound.error
        );

        // Remove the worker's remote execution binding on the home kernel.
        app_handle
            .lock()
            .await
            .agents()
            .clear_remote_execution(&agent_id)
            .unwrap();

        // Replaying the EXACT same encrypted_request (same dedup key!) must be DENIED,
        // never returning the cached encrypted credential secret.
        let replayed = handle_daemon_peer_request(
            &router,
            &state,
            &worker.daemon_id,
            Some(identity),
            encrypted_request,
        )
        .await;
        assert!(
            replayed.encrypted_response.is_none(),
            "cached encrypted credential must never be returned after binding removal"
        );
        let err = replayed
            .error
            .expect("replay after worker binding removal must return an error");
        assert!(
            err.code == "unauthorized" || err.message.contains("remote-backed"),
            "unexpected replay refusal error: {err:?}"
        );
    }
    #[test]
    fn ordinary_lease_caller_rejects_service_identity() {
        let mut identity = scoped_machine_identity("service-1", None);
        identity.subject_kind = RelaySubjectKind::Service;
        let payload = EncryptedRelayPayload {
            sender_public_key: "sender-key".to_string(),
            nonce: String::new(),
            ciphertext: String::new(),
        };
        let error = ordinary_lease_caller("home-kernel", Some(&identity), &payload)
            .expect_err("a service identity cannot own an execution lease");
        assert_eq!(error.code, "unauthorized");
    }

    #[test]
    fn lease_worker_peer_allowlist_is_closed_and_peer_suffix_is_canonical() {
        assert!(lease_worker_peer_request_allowed(&RelayPeerRequest::Ping {
            value: "health".to_string(),
        }));
        assert!(lease_worker_peer_request_allowed(
            &RelayPeerRequest::CreateExecutionLease {
                home_kernel_id: "home-kernel".to_string(),
                home_session_id: "home-session".to_string(),
                home_agent_id: "home-agent".to_string(),
                home_agent_metaagent: false,
                owner_user_id: "user-1".to_string(),
            }
        ));
        assert!(!lease_worker_peer_request_allowed(
            &RelayPeerRequest::OpenRoomDisplay {
                session_id: "session-1".to_string(),
                slice_id: "slice-1".to_string(),
                viewer_public_key: "viewer-key".to_string(),
            }
        ));
        assert_eq!(canonical_peer_daemon_id("home-kernel"), Some("home-kernel"));
        assert_eq!(
            canonical_peer_daemon_id("home-kernel:peer-tmp:daemon-peer-tmp-4242-1767225600123-7"),
            Some("home-kernel")
        );
        assert_eq!(
            canonical_peer_daemon_id(
                "home-kernel:peer-tmp:daemon-peer-tmp-4242-1767225600123-7-forged"
            ),
            None
        );
        assert_eq!(
            canonical_peer_daemon_id(":peer-tmp:daemon-peer-tmp-4242-1767225600123-7"),
            None
        );
    }
    use crate::managed_context::package::ManagedContextPlanBinding;
    use crate::runtime::terminal_pairings::public_key_thumbprint;
    use crate::secret::{
        export_transferred_vault_snapshot, lock_chariox_encrypted_vault,
        unlock_chariox_encrypted_vault, VaultUnlockLease,
    };
    use crate::transport::relay_peer::{
        RelayManagedContextCapability, RelayManagedContextChunk, RelayManagedContextTransferPhase,
    };
    use crate::{DaemonApp, DaemonConfig};

    fn scoped_kernel_identity(
        public_key_thumbprint: Option<String>,
        expires_at_ms: u64,
    ) -> RelayCallerIdentity {
        RelayCallerIdentity {
            realm_id: "realm-1".to_string(),
            subject: "source-kernel-1".to_string(),
            subject_kind: RelaySubjectKind::Kernel,
            expires_at_ms,
            token_id: Some("token-1".to_string()),
            user_id: Some("user-1".to_string()),
            public_key_thumbprint,
        }
    }

    fn scoped_machine_identity(
        subject: &str,
        public_key_thumbprint: Option<String>,
    ) -> RelayCallerIdentity {
        RelayCallerIdentity {
            realm_id: "realm-1".to_string(),
            subject: subject.to_string(),
            subject_kind: RelaySubjectKind::Machine,
            expires_at_ms: u64::MAX,
            token_id: Some("token-1".to_string()),
            user_id: Some("user-1".to_string()),
            public_key_thumbprint,
        }
    }

    fn lease_worker_config() -> DaemonConfig {
        let mut config = DaemonConfig::for_tests();
        config.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
        config.remote_lease_capacity = Some(1);
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            kernel_id: None,
            kernel_credential: None,
            kernel_public_key_thumbprint: None,
            realm_id: "realm-1".to_string(),
            user_id: "user-1".to_string(),
            machine_id: Some("machine-worker-1".to_string()),
            ..PersistedCloudRelayProfile::default()
        });
        config
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing send_lease_worker_request operation signature and explicit context arguments"
    )]
    async fn send_lease_worker_request(
        router: &Arc<CommandRouter>,
        state: &Arc<RwLock<RelayClientState>>,
        from_daemon_id: &str,
        identity: RelayCallerIdentity,
        source_private_key: &str,
        target_public_key: &str,
        request: RelayPeerRequest,
    ) -> RelayRequestOutcome {
        let encrypted_request = relay_crypto::encrypt_payload_for_peer(
            source_private_key,
            target_public_key,
            &serde_json::to_vec(&request).expect("serialize lease request"),
        )
        .expect("encrypt lease request");
        Box::pin(handle_daemon_peer_request(
            router,
            state,
            from_daemon_id,
            Some(identity),
            encrypted_request,
        ))
        .await
    }

    fn decode_lease_worker_response(
        source_private_key: &str,
        outcome: RelayRequestOutcome,
    ) -> RelayPeerResponse {
        assert!(outcome.error.is_none(), "worker request should succeed");
        let encrypted_response = outcome
            .encrypted_response
            .expect("worker should return an encrypted response");
        let decrypted =
            relay_crypto::decrypt_payload_for_private_key(source_private_key, &encrypted_response)
                .expect("response should decrypt");
        crate::transport::relay_peer::open_peer_plaintext(&decrypted.plaintext)
            .expect("response should decode")
    }

    /// MP-08 / MP-09 / MP-10 / MP-11: `chariox.file.copy` slices reach a leased agent's workspace
    /// only from the home that holds its lease, through the real encrypted peer handler.

    // Review of the L15 squash (P1): a forwarding peer counts as one of the owner's own kernels
    // (row 405 owner reach for leased agents) only when its bound relay identity is this kernel's
    // Cloud user in the same realm; another user, another realm, a slice, a Kernel identity of
    // another sender, or a kernel with no Cloud owner never does.
    #[test]
    fn only_a_peer_of_the_same_cloud_owner_is_the_owners_kernel() {
        let _env = crate::env_lock::lock();
        let router = |cloud: bool| {
            let mut config = lease_worker_config();
            config.kernel_runtime_role = crate::config::KernelRuntimeRole::General;
            config.remote_lease_capacity = None;
            if !cloud {
                config.cloud_relay = None;
            }
            CommandRouter::with_interactive_capacity(
                Arc::new(Mutex::new(
                    DaemonApp::bootstrap(config).expect("kernel should boot"),
                )),
                1,
            )
        };
        let identity =
            |kind: RelaySubjectKind, subject: &str, realm: &str, user: &str| RelayCallerIdentity {
                realm_id: realm.to_string(),
                subject: subject.to_string(),
                subject_kind: kind,
                expires_at_ms: u64::MAX,
                token_id: Some("token-1".to_string()),
                user_id: Some(user.to_string()),
                public_key_thumbprint: None,
            };
        let home = router(true);
        let sender = "kernel-worker";
        for (case, peer, expected) in [
            (
                "same owner, machine identity",
                identity(RelaySubjectKind::Machine, "machine-2", "realm-1", "user-1"),
                true,
            ),
            (
                "same owner, its own kernel identity",
                identity(RelaySubjectKind::Kernel, sender, "realm-1", "user-1"),
                true,
            ),
            (
                "another user",
                identity(RelaySubjectKind::Machine, "machine-2", "realm-1", "user-2"),
                false,
            ),
            (
                "another realm",
                identity(RelaySubjectKind::Machine, "machine-2", "realm-2", "user-1"),
                false,
            ),
            (
                "a kernel identity of another sender",
                identity(RelaySubjectKind::Kernel, "kernel-else", "realm-1", "user-1"),
                false,
            ),
            (
                "a slice",
                identity(RelaySubjectKind::Kernel, "slice:one", "realm-1", "user-1"),
                false,
            ),
        ] {
            let subject_sender = if peer.subject.starts_with("slice:") {
                peer.subject.clone()
            } else {
                sender.to_string()
            };
            assert_eq!(
                home.peer_is_owners_kernel(&peer, &subject_sender),
                expected,
                "{case}"
            );
        }
        assert!(
            !router(false).peer_is_owners_kernel(
                &identity(RelaySubjectKind::Machine, "machine-2", "realm-1", "user-1"),
                sender,
            ),
            "a kernel with no Cloud owner treats no peer as its owner's"
        );
    }

    #[tokio::test]
    async fn a_bound_same_owner_worker_reaches_kernel_requests_through_the_encrypted_handler() {
        let _env = crate::env_lock::lock();
        let worktree =
            crate::test_support::TestWorktree::new("same-owner-encrypted-kernel-request");
        let mut config = lease_worker_config();
        config.kernel_runtime_role = crate::config::KernelRuntimeRole::General;
        config.remote_lease_capacity = None;
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request().with_owner_user_id("user-1"))
            .unwrap();
        app.agents()
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "owner-worker".into(),
                    worker_machine_id: "owner-machine".into(),
                    execution_lease_id: "owner-lease".into(),
                    leased_agent_id: "owner-leased-agent".into(),
                    active_worker_provider_run_id: Some("owner-worker-run".into()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(RELAY_PEER_PROTOCOL_VERSION),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            4,
        ));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let private = relay_crypto::generate_private_key_base64();
        let public = relay_crypto::public_key_from_private_key_base64(&private).unwrap();
        let identity =
            scoped_machine_identity("owner-machine", Some(public_key_thumbprint(&public)));
        let context = crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext {
            home_kernel_id: config.daemon_id.clone(),
            home_session_id: session.id().into(),
            home_agent_id: agent.id().into(),
            home_prompt_id: None,
            leased_agent_id: "owner-leased-agent".into(),
            worker_kernel_id: "owner-worker".into(),
            worker_machine_id: "owner-machine".into(),
            worker_provider_run_id: "owner-worker-run".into(),
            worker_worktree_path: worktree.path().display().to_string(),
            worker_workspace_identity: crate::io::WorkspaceIdentity::local(
                worktree.path().display().to_string(),
            ),
        };
        let ask = |identity| {
            let (router, state, private, context) = (
                router.clone(),
                state.clone(),
                private.clone(),
                context.clone(),
            );
            let target = config.relay_public_key.clone();
            async move {
                send_authenticated_peer_request_for_test(
                    &router,
                    &state,
                    "owner-worker",
                    identity,
                    &private,
                    &target,
                    RelayPeerRequest::ForwardMetaRuntimeTool {
                        context,
                        tool_name: "chariox_kernel_request".into(),
                        arguments: serde_json::json!({"request":{"ListSessions":null}}),
                    },
                )
                .await
            }
        };
        let first = ask(identity.clone()).await;
        assert!(matches!(&first, Ok(RelayPeerResponse::MetaRuntimeToolHandled { result })
            if result.ok && result.payload.to_string().contains("SessionsListed")),
            "the real encrypted handler must compose the bound same-owner identity with home reach: {first:?}");
        let mut unbound = identity.clone();
        unbound.public_key_thumbprint = Some("not-the-encrypted-sender".into());
        assert!(
            ask(unbound).await.is_err(),
            "same-owner metadata without sender binding must not grant owner reach"
        );
        let mut foreign = identity.clone();
        foreign.user_id = Some("another-owner".into());
        assert!(
            ask(foreign).await.is_err(),
            "the same authenticated sender of another owner still needs its own sudo authority"
        );
        let after = ask(identity).await;
        assert!(
            matches!(after, Ok(RelayPeerResponse::MetaRuntimeToolHandled { result }) if result.ok),
            "refused peers must not change the current owner's successful encrypted path"
        );
    }

    // MP-08 / MP-09 / MP-10 / MP-11 (files r1): the files of this machine answer a kernel of the
    // same Cloud owner and nobody else, and never from the kernel's own state.
    #[test]
    fn machine_file_requests_serve_only_a_kernel_of_the_same_owner() {
        std::thread::Builder::new()
            .name("machine file admission test".to_string())
            .stack_size(32 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("machine file test runtime")
                    .block_on(machine_file_requests_serve_only_a_kernel_of_the_same_owner_inner());
            })
            .expect("machine file test thread")
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    }

    async fn machine_file_requests_serve_only_a_kernel_of_the_same_owner_inner() {
        let _env = crate::env_lock::lock();
        let folder = crate::test_support::TestWorktree::new("machine-file-admission");
        std::fs::write(folder.path().join("notes.txt"), b"for my other machine").unwrap();
        let state_home = folder.path().join("kernel-home");
        std::fs::create_dir_all(state_home.join("vault")).unwrap();
        std::fs::write(state_home.join("vault/vault.json"), b"secret").unwrap();
        let previous = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &state_home);

        let peer_private_key = relay_crypto::generate_private_key_base64();
        let peer_public_key = relay_crypto::public_key_from_private_key_base64(&peer_private_key)
            .expect("peer public key");
        let thumbprint = public_key_thumbprint(&peer_public_key);
        let mut config = lease_worker_config();
        config.kernel_runtime_role = crate::config::KernelRuntimeRole::General;
        config.remote_lease_capacity = None;
        let app = DaemonApp::bootstrap(config).expect("kernel should boot");
        let target_public_key = app.config().relay_public_key.clone();
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            2,
        ));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let ask = |identity: RelayCallerIdentity, request: RelayPeerRequest| {
            let (router, state) = (router.clone(), state.clone());
            let (private_key, target) = (peer_private_key.clone(), target_public_key.clone());
            async move {
                send_authenticated_peer_request_for_test(
                    &router,
                    &state,
                    "kernel-other",
                    identity,
                    &private_key,
                    &target,
                    request,
                )
                .await
            }
        };
        let read = |path: std::path::PathBuf| RelayPeerRequest::ReadMachineFile {
            path: path.display().to_string(),
            offset: 0,
        };
        let notes = folder.path().join("notes.txt");

        // The same owner reads the file...
        let same_owner = scoped_machine_identity("machine-other", Some(thumbprint.clone()));
        let RelayPeerResponse::FileSliceRead { content, .. } =
            ask(same_owner.clone(), read(notes.clone()))
                .await
                .expect("a kernel of the same owner is served")
        else {
            panic!("a slice")
        };
        assert_eq!(&**content.decode().unwrap(), b"for my other machine");
        // ...but not the kernel's own state, and cannot write through a read.
        let RelayPeerResponse::FileRefused { reason } = ask(
            same_owner.clone(),
            read(state_home.join("vault/vault.json")),
        )
        .await
        .unwrap() else {
            panic!("a refusal")
        };
        assert!(reason.contains("own state or Vault"), "{reason}");
        // It is served the person's contacts too.
        let contacts = RelayPeerRequest::ReadContactChanges { after: None };
        assert!(matches!(
            ask(same_owner.clone(), contacts.clone()).await,
            Ok(RelayPeerResponse::ContactChanges { more: false, .. })
        ));
        // Another owner, an identity without the key binding, and a service are refused.
        let mut other_owner = same_owner.clone();
        other_owner.user_id = Some("someone-else".to_string());
        let mut other_realm = same_owner.clone();
        other_realm.realm_id = "realm-2".to_string();
        let unbound = scoped_machine_identity("machine-other", None);
        for identity in [other_owner, other_realm, unbound] {
            for request in [
                read(notes.clone()),
                RelayPeerRequest::ListMachineDirectory {
                    path: folder.path().display().to_string(),
                    offset: 0,
                },
                RelayPeerRequest::DeleteMachinePath {
                    path: notes.display().to_string(),
                    expect_revision: None,
                },
                contacts.clone(),
                RelayPeerRequest::ReadContactPhoto {
                    sha256: "ab".repeat(32),
                },
            ] {
                let refused = ask(identity.clone(), request).await;
                assert!(
                    matches!(&refused, Err(error) if error.code == "unauthorized"),
                    "{refused:?}"
                );
            }
        }
        assert!(notes.exists());
        match previous {
            Some(value) => std::env::set_var("CHARIOX_HOME", value),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
    }

    // The managed startup check reads a probe file of the kernel's own machine through the
    // relay. A leased worker is such a kernel: it answers that read from itself and from no
    // other kernel, and answers no other file request.
    #[test]
    fn a_lease_worker_serves_its_own_startup_file_probe_and_nothing_else() {
        run_on_large_stack(
            "lease worker startup probe test",
            a_lease_worker_serves_its_own_startup_file_probe_and_nothing_else_inner(),
        );
    }

    async fn a_lease_worker_serves_its_own_startup_file_probe_and_nothing_else_inner() {
        let _env = crate::env_lock::lock();
        let folder = crate::test_support::TestWorktree::new("lease-worker-startup-probe");
        std::fs::write(folder.path().join("probe.py"), b"result = 1\n").unwrap();
        let state_home = folder.path().join("kernel-home");
        std::fs::create_dir_all(&state_home).unwrap();
        let previous = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &state_home);

        let app = DaemonApp::bootstrap(lease_worker_config()).expect("worker should boot");
        let own_id = app.config().daemon_id.clone();
        let own_public_key = app.config().relay_public_key.clone();
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            2,
        ));
        let own_private_key = router.relay_private_key();
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let probe = folder.path().join("probe.py");
        let read = RelayPeerRequest::ReadMachineFile {
            path: probe.display().to_string(),
            offset: 0,
        };
        let own_identity = scoped_machine_identity(
            "machine-worker-1",
            Some(public_key_thumbprint(&own_public_key)),
        );

        // The worker's own probe is served...
        let served = send_authenticated_peer_request_for_test(
            &router,
            &state,
            &own_id,
            own_identity.clone(),
            &own_private_key,
            &own_public_key,
            read.clone(),
        )
        .await
        .expect("a lease worker answers its own startup file probe");
        let RelayPeerResponse::FileSliceRead { content, .. } = served else {
            panic!("a slice")
        };
        assert_eq!(&**content.decode().unwrap(), b"result = 1\n");

        // ...no other file request from itself is...
        for request in [
            RelayPeerRequest::ListMachineDirectory {
                path: folder.path().display().to_string(),
                offset: 0,
            },
            RelayPeerRequest::DeleteMachinePath {
                path: probe.display().to_string(),
                expect_revision: None,
            },
        ] {
            let refused = send_authenticated_peer_request_for_test(
                &router,
                &state,
                &own_id,
                own_identity.clone(),
                &own_private_key,
                &own_public_key,
                request,
            )
            .await;
            assert!(refused.is_err(), "{refused:?}");
        }
        assert!(probe.exists());

        // ...and another kernel of the same owner reads nothing from a worker.
        let other_private_key = relay_crypto::generate_private_key_base64();
        let other_public_key = relay_crypto::public_key_from_private_key_base64(&other_private_key)
            .expect("peer public key");
        let refused = send_authenticated_peer_request_for_test(
            &router,
            &state,
            "kernel-other",
            scoped_machine_identity(
                "machine-other",
                Some(public_key_thumbprint(&other_public_key)),
            ),
            &other_private_key,
            &own_public_key,
            read,
        )
        .await;
        assert!(refused.is_err(), "{refused:?}");
        match previous {
            Some(value) => std::env::set_var("CHARIOX_HOME", value),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
    }

    fn run_on_large_stack(
        name: &str,
        future: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        std::thread::Builder::new()
            .name(name.to_string())
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("test runtime")
                    .block_on(future);
            })
            .expect("test thread")
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    }

    fn assert_unauthorized(refused: Result<RelayPeerResponse, RelayError>) {
        assert!(
            matches!(&refused, Err(error) if error.code == "unauthorized"),
            "{refused:?}"
        );
    }

    // A slice has no Cloud profile, so the same-owner check can never admit its home: it serves
    // the machine files of the home it is provisioned to and nobody else.
    #[test]
    fn a_slice_serves_machine_files_only_to_its_pinned_home() {
        run_on_large_stack(
            "slice machine file admission test",
            a_slice_serves_machine_files_only_to_its_pinned_home_inner(),
        );
    }

    async fn a_slice_serves_machine_files_only_to_its_pinned_home_inner() {
        let _env = crate::env_lock::lock();
        let folder = crate::test_support::TestWorktree::new("slice-machine-file-admission");
        std::fs::write(folder.path().join("notes.txt"), b"for my slice").unwrap();
        let state_home = folder.path().join("kernel-home");
        std::fs::create_dir_all(&state_home).unwrap();
        let previous = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &state_home);

        let home_private_key = relay_crypto::generate_private_key_base64();
        let home_public_key = relay_crypto::public_key_from_private_key_base64(&home_private_key)
            .expect("home public key");
        let home_thumbprint = public_key_thumbprint(&home_public_key);
        let other_private_key = relay_crypto::generate_private_key_base64();
        let other_public_key = relay_crypto::public_key_from_private_key_base64(&other_private_key)
            .expect("other public key");
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = None;
        config.managed_slice_relay_owner_public_key = Some(home_public_key.clone());
        config.room_environment_worker_binding =
            Some(crate::config::RoomEnvironmentWorkerBinding {
                home_kernel_id: "kernel-home".into(),
                home_public_key: home_public_key.clone(),
                session_id: "home-session".into(),
                slice_id: "owned-slice".into(),
                provisioned_slice_id: Some("owned-slice".into()),
            });
        let app = DaemonApp::bootstrap(config).expect("slice kernel should boot");
        let slice_public_key = app.config().relay_public_key.clone();
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            2,
        ));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let notes = folder.path().join("notes.txt").display().to_string();
        let read = || RelayPeerRequest::ReadMachineFile {
            path: notes.clone(),
            offset: 0,
        };
        let ask = |sender: &str, identity: RelayCallerIdentity, private_key: &str| {
            let (router, state) = (router.clone(), state.clone());
            let (sender, private_key, target) = (
                sender.to_string(),
                private_key.to_string(),
                slice_public_key.clone(),
            );
            let request = read();
            async move {
                send_authenticated_peer_request_for_test(
                    &router,
                    &state,
                    &sender,
                    identity,
                    &private_key,
                    &target,
                    request,
                )
                .await
            }
        };

        let home = scoped_machine_identity("machine-home", Some(home_thumbprint));
        let served = ask("kernel-home", home.clone(), &home_private_key)
            .await
            .expect("the pinned home is served");
        let RelayPeerResponse::FileSliceRead { content, .. } = served else {
            panic!("{served:?}")
        };
        assert_eq!(&**content.decode().unwrap(), b"for my slice");
        // Another kernel of the same owner, or one holding another key, is not the home.
        assert_unauthorized(ask("kernel-other", home.clone(), &home_private_key).await);
        let other = scoped_machine_identity(
            "machine-home",
            Some(public_key_thumbprint(&other_public_key)),
        );
        assert_unauthorized(ask("kernel-home", other, &other_private_key).await);
        assert_unauthorized(
            ask(
                "kernel-home",
                scoped_machine_identity("machine-home", None),
                &home_private_key,
            )
            .await,
        );
        match previous {
            Some(value) => std::env::set_var("CHARIOX_HOME", value),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
    }

    // The slice pulls the files it copies from its home, so the home serves the slices it
    // provisioned, which carry no Cloud profile either, and no other slice.
    #[test]
    fn a_home_serves_machine_files_to_its_own_slices_only() {
        run_on_large_stack(
            "home machine file admission test",
            a_home_serves_machine_files_to_its_own_slices_only_inner(),
        );
    }

    async fn a_home_serves_machine_files_to_its_own_slices_only_inner() {
        let _env = crate::env_lock::lock();
        let folder = crate::test_support::TestWorktree::new("home-machine-file-admission");
        std::fs::write(folder.path().join("notes.txt"), b"for my slice").unwrap();
        let state_home = folder.path().join("kernel-home");
        std::fs::create_dir_all(&state_home).unwrap();
        let previous = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &state_home);

        let slice_private_key = relay_crypto::generate_private_key_base64();
        let slice_public_key = relay_crypto::public_key_from_private_key_base64(&slice_private_key)
            .expect("slice public key");
        let thumbprint = public_key_thumbprint(&slice_public_key);
        let mut config = lease_worker_config();
        config.kernel_runtime_role = crate::config::KernelRuntimeRole::General;
        config.remote_lease_capacity = None;
        let app = DaemonApp::bootstrap(config).expect("home kernel should boot");
        let home_public_key = app.config().relay_public_key.clone();
        let home_id = app.config().daemon_id.clone();
        let host_machine_id = app.config().host_machine_id.clone();
        let slices = app.slices();
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            2,
        ));
        let create_slice = |name: &str, owner_kernel_id: &str| {
            slices
                .create(
                    owner_kernel_id,
                    &host_machine_id,
                    crate::slice::CreateSliceInput {
                        source_slice_ref: None,
                        name: name.into(),
                        backend: crate::slice::SliceBackendKind::LocalDocker,
                        os: "linux".into(),
                        display_mode: crate::slice::SliceDisplayMode::Headed,
                        display_backend: Default::default(),
                        workspace_id: None,
                        worktree_id: None,
                        workspace_mount: None,
                        development: None,
                        worker_kernel_ref: Some(format!("{name}-worker")),
                        display_url: None,
                        provider_auth: Vec::new(),
                        from_saved_state: None,
                        now_ms: 1,
                    },
                )
                .expect("slice record")
        };
        create_slice("own", &home_id);
        create_slice("foreign", "someone-elses-home");
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let notes = folder.path().join("notes.txt").display().to_string();
        let ask = |sender: &str, identity: RelayCallerIdentity| {
            let (router, state) = (router.clone(), state.clone());
            let (sender, private_key, target) = (
                sender.to_string(),
                slice_private_key.clone(),
                home_public_key.clone(),
            );
            let request = RelayPeerRequest::ReadMachineFile {
                path: notes.clone(),
                offset: 0,
            };
            async move {
                send_authenticated_peer_request_for_test(
                    &router,
                    &state,
                    &sender,
                    identity,
                    &private_key,
                    &target,
                    request,
                )
                .await
            }
        };

        // A slice carries no Cloud user, so only the home's own slice records can admit it.
        let mut slice = scoped_machine_identity("machine-slice", Some(thumbprint.clone()));
        slice.user_id = None;
        let served = ask("own-worker", slice.clone())
            .await
            .expect("a slice of this home is served");
        let RelayPeerResponse::FileSliceRead { content, .. } = served else {
            panic!("{served:?}")
        };
        assert_eq!(&**content.decode().unwrap(), b"for my slice");
        // A slice of another home, an unknown kernel and another realm are refused.
        assert_unauthorized(ask("foreign-worker", slice.clone()).await);
        assert_unauthorized(ask("unknown-worker", slice.clone()).await);
        let mut other_realm = slice.clone();
        other_realm.realm_id = "realm-2".to_string();
        assert_unauthorized(ask("own-worker", other_realm).await);
        match previous {
            Some(value) => std::env::set_var("CHARIOX_HOME", value),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
    }

    #[test]
    fn leased_agent_file_slices_serve_only_the_home_that_holds_the_lease() {
        std::thread::Builder::new()
            .name("leased-agent-file".to_string())
            .stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("leased agent file test runtime")
                    .block_on(
                        leased_agent_file_slices_serve_only_the_home_that_holds_the_lease_inner(),
                    );
            })
            .expect("leased agent file test thread")
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    }

    async fn leased_agent_file_slices_serve_only_the_home_that_holds_the_lease_inner() {
        let source_private_key = relay_crypto::generate_private_key_base64();
        let source_public_key =
            relay_crypto::public_key_from_private_key_base64(&source_private_key)
                .expect("home public key");
        let source_thumbprint = public_key_thumbprint(&source_public_key);
        let mut config = lease_worker_config();
        config.accept_remote_leases = true;
        let mut worker_app = DaemonApp::bootstrap(config).expect("worker should boot");
        let target_public_key = worker_app.config().relay_public_key.clone();
        let lease = RemoteLeaseRuntime::new(&mut worker_app)
            .create_bound_execution_lease(
                "source-kernel-1",
                "home-session-file",
                "home-agent-file",
                false,
                "user-1",
                crate::app::LeaseCallerBinding {
                    home_kernel_id: "source-kernel-1".to_string(),
                    authenticated_machine_id: "machine-home-1".to_string(),
                    owner_user_id: "user-1".to_string(),
                    realm_id: "realm-1".to_string(),
                    public_key_thumbprint: source_thumbprint.clone(),
                },
            )
            .expect("bound execution lease should be created");
        let folder = crate::test_support::TestWorktree::new("leased-agent-file");
        let leased_agent = RemoteLeaseRuntime::new(&mut worker_app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                Some(folder.path().display().to_string()),
                None,
            )
            .expect("leased agent should be created");
        let workspace = RemoteLeaseRuntime::new(&mut worker_app)
            .leased_agent_workspace(&leased_agent.id)
            .expect("the leased agent has a workspace");
        let worker_app = Arc::new(Mutex::new(worker_app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::clone(&worker_app),
            1,
        ));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let identity = scoped_machine_identity("machine-home-1", Some(source_thumbprint));
        let bytes = b"a git bundle, byte for byte\n\n".to_vec();
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        let write = |path: &str| RelayPeerRequest::WriteLeasedAgentFile {
            leased_agent_id: leased_agent.id.clone(),
            path: path.to_string(),
            offset: 0,
            total_size: bytes.len() as u64,
            sha256: sha256.clone(),
            overwrite: false,
            content: crate::transport::relay_peer::RemoteFileBytes::encode(&bytes),
        };
        let send = |request| {
            send_lease_worker_request(
                &router,
                &state,
                "source-kernel-1",
                identity.clone(),
                &source_private_key,
                &target_public_key,
                request,
            )
        };

        let written = send(write("inbox/x.bundle")).await;
        assert_eq!(
            decode_lease_worker_response(&source_private_key, written),
            RelayPeerResponse::LeasedAgentFileWritten {
                received: bytes.len() as u64,
                sha256: Some(sha256.clone()),
            }
        );
        assert_eq!(
            fs::read(workspace.root.join("inbox/x.bundle")).unwrap(),
            bytes
        );
        let read = send(RelayPeerRequest::ReadLeasedAgentFile {
            leased_agent_id: leased_agent.id.clone(),
            path: "inbox/x.bundle".to_string(),
            offset: 0,
        })
        .await;
        let RelayPeerResponse::FileSliceRead {
            size_bytes,
            sha256: read_sha256,
            content,
            ..
        } = decode_lease_worker_response(&source_private_key, read)
        else {
            panic!("the worker should answer with a slice");
        };
        assert_eq!(
            (size_bytes, read_sha256, content.decode().unwrap().to_vec()),
            (bytes.len() as u64, Some(sha256.clone()), bytes.clone())
        );
        let hook = send(write(".git/hooks/pre-commit")).await;
        assert!(matches!(
            decode_lease_worker_response(&source_private_key, hook),
            RelayPeerResponse::FileRefused { reason } if reason.contains(".git")
        ));
        assert!(!workspace.root.join(".git/hooks/pre-commit").exists());

        let stranger_private_key = relay_crypto::generate_private_key_base64();
        let stranger_public_key =
            relay_crypto::public_key_from_private_key_base64(&stranger_private_key)
                .expect("stranger public key");
        let stranger = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            scoped_machine_identity(
                "machine-home-1",
                Some(public_key_thumbprint(&stranger_public_key)),
            ),
            &stranger_private_key,
            &target_public_key,
            write("planted"),
        )
        .await;
        assert_eq!(
            stranger.error.expect("a stranger must be refused").code,
            "unauthorized"
        );
        assert!(!workspace.root.join("planted").exists());
    }

    #[test]
    fn lease_worker_receipt_query_and_reconciliation_preserve_exact_identity() {
        std::thread::Builder::new()
            .name("lease-worker-prompt-receipt".to_string())
            .stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("receipt query test runtime")
                    .block_on(
                        lease_worker_receipt_query_returns_only_exact_active_prompt_without_mutation_inner(),
                    );
            })
            .expect("receipt query test thread")
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    }

    async fn lease_worker_receipt_query_returns_only_exact_active_prompt_without_mutation_inner() {
        let source_private_key = relay_crypto::generate_private_key_base64();
        let source_public_key =
            relay_crypto::public_key_from_private_key_base64(&source_private_key)
                .expect("home public key");
        let source_thumbprint = public_key_thumbprint(&source_public_key);
        let mut config = lease_worker_config();
        config.accept_remote_leases = true;
        let mut worker_app = DaemonApp::bootstrap(config).expect("worker should boot");
        let target_public_key = worker_app.config().relay_public_key.clone();
        let caller = crate::app::LeaseCallerBinding {
            home_kernel_id: "source-kernel-1".to_string(),
            authenticated_machine_id: "machine-home-1".to_string(),
            owner_user_id: "user-1".to_string(),
            realm_id: "realm-1".to_string(),
            public_key_thumbprint: source_thumbprint.clone(),
        };
        let lease = RemoteLeaseRuntime::new(&mut worker_app)
            .create_bound_execution_lease(
                "source-kernel-1",
                "home-session-receipt-handler",
                "home-agent-receipt-handler",
                false,
                "user-1",
                caller,
            )
            .expect("bound execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut worker_app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let home_prompt_id = "home-prompt-handler-exact";
        let git_context = crate::transport::relay_peer::RemoteGitTurnContext {
            home_session_id: lease.home_session_id.clone(),
            home_agent_id: lease.home_agent_id.clone(),
            home_prompt_id: home_prompt_id.to_string(),
            home_turn_id: "home-turn-handler-exact".to_string(),
            source_attachment_id: None,
            workspace_live_sync_mode: None,
            prompt_origin: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            prompt_summary: "receipt query handler test".to_string(),
        };
        let (provider_run_id, outcome) = RemoteLeaseRuntime::new(&mut worker_app)
            .submit_leased_prompt_with_workflow_context(
                &leased_agent.id,
                "receipt query handler prompt\n",
                Vec::new(),
                None,
                Some(git_context),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .expect("worker should accept the prompt");
        assert!(matches!(
            outcome,
            crate::session::PromptSubmissionOutcome::Started { .. }
        ));

        let worker_app = Arc::new(Mutex::new(worker_app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::clone(&worker_app),
            1,
        ));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let identity = scoped_machine_identity("machine-home-1", Some(source_thumbprint));
        let query = |home_prompt_id: &str| RelayPeerRequest::GetLeasedPromptReceipt {
            leased_agent_id: leased_agent.id.clone(),
            home_prompt_id: home_prompt_id.to_string(),
        };

        let exact = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            identity.clone(),
            &source_private_key,
            &target_public_key,
            query(home_prompt_id),
        )
        .await;
        assert_eq!(
            decode_lease_worker_response(&source_private_key, exact),
            RelayPeerResponse::LeasedPromptReceiptQueried {
                receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                    home_prompt_id: home_prompt_id.to_string(),
                    worker_provider_run_id: provider_run_id.clone(),
                    phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                    target_home_prompt_id: None,
                    execution_lease_id: Some(lease.id.clone()),
                }),
            }
        );

        let unrelated = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            identity.clone(),
            &source_private_key,
            &target_public_key,
            query("other-home-prompt"),
        )
        .await;
        assert_eq!(
            decode_lease_worker_response(&source_private_key, unrelated),
            RelayPeerResponse::LeasedPromptReceiptQueried { receipt: None }
        );

        let repeated = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            identity.clone(),
            &source_private_key,
            &target_public_key,
            query(home_prompt_id),
        )
        .await;
        assert_eq!(
            decode_lease_worker_response(&source_private_key, repeated),
            RelayPeerResponse::LeasedPromptReceiptQueried {
                receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                    home_prompt_id: home_prompt_id.to_string(),
                    worker_provider_run_id: provider_run_id.clone(),
                    phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                    target_home_prompt_id: None,
                    execution_lease_id: Some(lease.id.clone()),
                }),
            }
        );

        let tombstone_steer_id = "queued-steer-tombstone-handler";
        let reconcile_request = RelayPeerRequest::ReconcileLeasedPromptSteerReceipt {
            leased_agent_id: leased_agent.id.clone(),
            steer_id: tombstone_steer_id.to_string(),
            target_home_prompt_id: home_prompt_id.to_string(),
            worker_provider_run_id: provider_run_id.clone(),
            execution_lease_id: lease.id.clone(),
        };
        let reconciled = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            identity.clone(),
            &source_private_key,
            &target_public_key,
            reconcile_request,
        )
        .await;
        assert_eq!(
            decode_lease_worker_response(&source_private_key, reconciled),
            RelayPeerResponse::LeasedPromptReceiptQueried {
                receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                    home_prompt_id: tombstone_steer_id.to_string(),
                    worker_provider_run_id: provider_run_id.clone(),
                    phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::SteerRejected,
                    target_home_prompt_id: Some(home_prompt_id.to_string()),
                    execution_lease_id: Some(lease.id.clone()),
                }),
            }
        );

        let input_count_before_late_request =
            worker_app.lock().await.terminal().input_records().len();
        let late_steer = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            identity.clone(),
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::SteerLeasedPrompt {
                leased_agent_id: leased_agent.id.clone(),
                steer_id: tombstone_steer_id.to_string(),
                target_home_prompt_id: home_prompt_id.to_string(),
                prompt: "late original steer must not reach provider input\n".to_string(),
                hidden_system_context: String::new(),
                attachments: Vec::new(),
            },
        )
        .await;
        let late_steer_error = late_steer
            .error
            .expect("a late original request must be rejected by its exact tombstone");
        assert_eq!(late_steer_error.code, "transport_error");
        assert!(late_steer_error.message.contains("already rejected"));
        assert_eq!(
            worker_app.lock().await.terminal().input_records().len(),
            input_count_before_late_request,
            "rejected late request must not reach provider input"
        );

        let tombstone_retry = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::ReconcileLeasedPromptSteerReceipt {
                leased_agent_id: leased_agent.id,
                steer_id: tombstone_steer_id.to_string(),
                target_home_prompt_id: home_prompt_id.to_string(),
                worker_provider_run_id: provider_run_id.clone(),
                execution_lease_id: lease.id.clone(),
            },
        )
        .await;
        assert_eq!(
            decode_lease_worker_response(&source_private_key, tombstone_retry),
            RelayPeerResponse::LeasedPromptReceiptQueried {
                receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                    home_prompt_id: tombstone_steer_id.to_string(),
                    worker_provider_run_id: provider_run_id,
                    phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::SteerRejected,
                    target_home_prompt_id: Some(home_prompt_id.to_string()),
                    execution_lease_id: Some(lease.id),
                }),
            }
        );
    }

    #[test]
    fn lease_worker_ignores_cloud_enrollment_claims_over_private_relay() {
        std::thread::Builder::new()
            .name("lease-worker-private-relay".to_string())
            .stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("lease worker private relay test runtime")
                    .block_on(
                        lease_worker_ignores_cloud_enrollment_claims_over_private_relay_inner(),
                    );
            })
            .expect("lease worker private relay test thread")
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    }

    async fn lease_worker_ignores_cloud_enrollment_claims_over_private_relay_inner() {
        // MP-08 / MP-10 / MP-11: only the Cloud relay vouches for enrollment claims.
        for (relay_url, admitted) in [(None, true), (Some("ws://operator-relay:49100"), false)] {
            let mut config = lease_worker_config();
            config.relay_url = relay_url.map(Into::into);
            config.relay_token = relay_url.map(|_| "synthetic-operator-transport".into());
            let app = DaemonApp::bootstrap(config).expect("lease worker should boot");
            let target_public_key = app.config().relay_public_key.clone();
            let router = Arc::new(CommandRouter::with_interactive_capacity(
                Arc::new(Mutex::new(app)),
                1,
            ));
            let state = Arc::new(RwLock::new(RelayClientState::default()));
            let source_private_key = relay_crypto::generate_private_key_base64();
            let source_public_key =
                relay_crypto::public_key_from_private_key_base64(&source_private_key)
                    .expect("source public key");
            let outcome = send_lease_worker_request(
                &router,
                &state,
                "source-kernel-1",
                scoped_machine_identity(
                    "machine-home-1",
                    Some(public_key_thumbprint(&source_public_key)),
                ),
                &source_private_key,
                &target_public_key,
                RelayPeerRequest::CreateExecutionLease {
                    home_kernel_id: "source-kernel-1".to_string(),
                    home_session_id: "session-1".to_string(),
                    home_agent_id: "agent-1".to_string(),
                    home_agent_metaagent: false,
                    owner_user_id: "user-1".to_string(),
                },
            )
            .await;
            assert_eq!(outcome.error.is_none(), admitted, "relay_url={relay_url:?}");
        }
    }

    #[test]
    fn lease_worker_binds_creation_and_idempotent_deletion_to_authenticated_home() {
        std::thread::Builder::new()
            .name("lease-worker-authority".to_string())
            .stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("lease worker authority test runtime")
                    .block_on(lease_worker_binds_creation_and_idempotent_deletion_to_authenticated_home_inner());
            })
            .expect("lease worker authority test thread")
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    }

    async fn lease_worker_binds_creation_and_idempotent_deletion_to_authenticated_home_inner() {
        let app = DaemonApp::bootstrap(lease_worker_config()).expect("lease worker should boot");
        let target_public_key = app.config().relay_public_key.clone();
        let app = Arc::new(Mutex::new(app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::clone(&app),
            1,
        ));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let source_private_key = relay_crypto::generate_private_key_base64();
        let source_public_key =
            relay_crypto::public_key_from_private_key_base64(&source_private_key)
                .expect("source public key");
        let identity = scoped_machine_identity(
            "machine-home-1",
            Some(public_key_thumbprint(&source_public_key)),
        );
        let request =
            |home_kernel_id: &str, owner_user_id: &str| RelayPeerRequest::CreateExecutionLease {
                home_kernel_id: home_kernel_id.to_string(),
                home_session_id: "session-1".to_string(),
                home_agent_id: "agent-1".to_string(),
                home_agent_metaagent: false,
                owner_user_id: owner_user_id.to_string(),
            };

        for forged in [
            request("forged-home", "user-1"),
            request("source-kernel-1", "forged-user"),
        ] {
            let outcome = send_lease_worker_request(
                &router,
                &state,
                "source-kernel-1",
                identity.clone(),
                &source_private_key,
                &target_public_key,
                forged,
            )
            .await;
            assert_eq!(
                outcome.error.expect("forged lease must fail").code,
                "unauthorized"
            );
        }
        let kernel_identity_denied = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            scoped_kernel_identity(Some(public_key_thumbprint(&source_public_key)), u64::MAX),
            &source_private_key,
            &target_public_key,
            request("source-kernel-1", "user-1"),
        )
        .await;
        assert_eq!(
            kernel_identity_denied
                .error
                .expect("kernel-scoped identity must not supply machine authority")
                .code,
            "unauthorized"
        );
        let mut mismatched_realm = identity.clone();
        mismatched_realm.realm_id = "realm-attacker".to_string();
        let denied = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            mismatched_realm,
            &source_private_key,
            &target_public_key,
            request("source-kernel-1", "user-1"),
        )
        .await;
        assert_eq!(
            denied.error.expect("cross-realm identity must fail").code,
            "unauthorized"
        );
        let mut mismatched_user = identity.clone();
        mismatched_user.user_id = Some("user-attacker".to_string());
        let denied = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            mismatched_user,
            &source_private_key,
            &target_public_key,
            request("source-kernel-1", "user-1"),
        )
        .await;
        assert_eq!(
            denied.error.expect("cross-user identity must fail").code,
            "unauthorized"
        );
        let confused_home = send_lease_worker_request(
            &router,
            &state,
            "forged-home:peer-tmp:daemon-peer-tmp-4243-1767225600123-8",
            identity.clone(),
            &source_private_key,
            &target_public_key,
            request("source-kernel-1", "user-1"),
        )
        .await;
        assert_eq!(
            confused_home
                .error
                .expect("transport name must match the claimed home kernel")
                .code,
            "unauthorized"
        );
        {
            let mut app = app.lock().await;
            assert_eq!(RemoteLeaseRuntime::new(&mut app).execution_lease_count(), 0);
        }

        let created = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1:peer-tmp:daemon-peer-tmp-4242-1767225600123-7",
            identity.clone(),
            &source_private_key,
            &target_public_key,
            request("source-kernel-1", "user-1"),
        )
        .await;
        let encrypted = created
            .encrypted_response
            .expect("lease response should encrypt");
        let plaintext =
            relay_crypto::decrypt_payload_for_private_key(&source_private_key, &encrypted)
                .expect("decrypt lease response");
        let RelayPeerResponse::ExecutionLeaseCreated { lease, .. } =
            crate::transport::relay_peer::open_peer_plaintext(&plaintext.plaintext)
                .expect("decode lease response")
        else {
            panic!("unexpected lease response")
        };

        let rotated_private_key = relay_crypto::generate_private_key_base64();
        let rotated_public_key =
            relay_crypto::public_key_from_private_key_base64(&rotated_private_key)
                .expect("rotated public key");
        let rotated_identity = scoped_machine_identity(
            "machine-home-1",
            Some(public_key_thumbprint(&rotated_public_key)),
        );
        let destroy = RelayPeerRequest::DestroyExecutionLease {
            lease_id: lease.id.clone(),
        };
        let rotated_denied = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            rotated_identity.clone(),
            &rotated_private_key,
            &target_public_key,
            destroy.clone(),
        )
        .await;
        assert_eq!(
            rotated_denied
                .error
                .expect("same-home replacement key must fail")
                .code,
            "unauthorized"
        );

        let attacker = scoped_machine_identity(
            "machine-attacker",
            Some(public_key_thumbprint(&source_public_key)),
        );
        let denied = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            attacker.clone(),
            &source_private_key,
            &target_public_key,
            destroy.clone(),
        )
        .await;
        assert_eq!(
            denied.error.expect("cross-home destroy must fail").code,
            "unauthorized"
        );

        for _ in 0..2 {
            let deleted = send_lease_worker_request(
                &router,
                &state,
                "source-kernel-1",
                identity.clone(),
                &source_private_key,
                &target_public_key,
                destroy.clone(),
            )
            .await;
            assert!(
                deleted.error.is_none(),
                "owner deletion and retry should succeed"
            );
        }
        let denied_retry = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            attacker,
            &source_private_key,
            &target_public_key,
            destroy,
        )
        .await;
        assert_eq!(
            denied_retry
                .error
                .expect("cross-home tombstone must fail")
                .code,
            "unauthorized"
        );
        let rotated_retry = send_lease_worker_request(
            &router,
            &state,
            "source-kernel-1",
            rotated_identity,
            &rotated_private_key,
            &target_public_key,
            RelayPeerRequest::DestroyExecutionLease { lease_id: lease.id },
        )
        .await;
        assert_eq!(
            rotated_retry
                .error
                .expect("replacement key must not claim the deletion tombstone")
                .code,
            "unauthorized"
        );
    }

    #[test]
    fn slice_bootstrap_requires_a_scoped_live_unbound_kernel_identity() {
        let live = scoped_kernel_identity(None, u64::MAX);
        assert_eq!(
            scoped_unbound_kernel_subject(Some(&live)).as_deref(),
            Some("source-kernel-1")
        );

        let mut legacy = live.clone();
        legacy.expires_at_ms = 0;
        legacy.token_id = None;
        assert!(scoped_unbound_kernel_subject(Some(&legacy)).is_none());

        let mut expired = live.clone();
        expired.expires_at_ms = 1;
        assert!(scoped_unbound_kernel_subject(Some(&expired)).is_none());

        let mut bound = live;
        bound.public_key_thumbprint = Some("bound-key".to_string());
        assert!(scoped_unbound_kernel_subject(Some(&bound)).is_none());
    }

    #[tokio::test]
    async fn peer_handler_rejects_invalid_scoped_kernel_identity_before_decryption() {
        let app = Arc::new(Mutex::new(
            DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("test daemon should bootstrap"),
        ));
        let router = Arc::new(CommandRouter::with_interactive_capacity(app, 1));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let malformed_request = EncryptedRelayPayload {
            sender_public_key: "request-sender-public-key".to_string(),
            nonce: "not-valid-base64".to_string(),
            ciphertext: "not-valid-base64".to_string(),
        };
        let identities = [
            scoped_kernel_identity(
                Some(public_key_thumbprint("different-public-key")),
                u64::MAX,
            ),
            scoped_kernel_identity(None, 1),
        ];

        for identity in identities {
            let outcome = handle_daemon_peer_request(
                &router,
                &state,
                "source-kernel-1",
                Some(identity),
                malformed_request.clone(),
            )
            .await;
            let error = outcome
                .error
                .expect("invalid scoped identity should be rejected");
            assert_eq!(error.code, "unauthorized");
            assert!(!error.retryable);
            assert!(outcome.encrypted_response.is_none());
        }
    }

    #[tokio::test]
    async fn managed_context_peer_request_requires_a_bound_kernel_identity() {
        let app =
            DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("test daemon should bootstrap");
        let target_public_key = app.config().relay_public_key.clone();
        let app = Arc::new(Mutex::new(app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(app, 1));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let request = RelayPeerRequest::ArmManagedContextImport {
            destination: None,
            plan: ManagedKernelContextPlan::empty_for_tests("context-1").package_binding(),
            target_environment_id: "environment-1".to_string(),
            target_kernel_id: "target-kernel-1".to_string(),
            target_key_thumbprint: "a".repeat(64),
            capability: RelayManagedContextCapability::new("c".repeat(43)),
            archive_sha256: "b".repeat(64),
            archive_size_bytes: 42,
        };
        let source_private_key = relay_crypto::generate_private_key_base64();
        let encrypted_request = relay_crypto::encrypt_payload_for_peer(
            &source_private_key,
            &target_public_key,
            &serde_json::to_vec(&request).expect("serialize managed context request"),
        )
        .expect("encrypt managed context request");

        let outcome =
            handle_daemon_peer_request(&router, &state, "source-kernel-1", None, encrypted_request)
                .await;
        assert!(outcome.error.is_none());
        let encrypted_response = outcome
            .encrypted_response
            .expect("identity rejection should stay encrypted");
        let decrypted =
            relay_crypto::decrypt_payload_for_private_key(&source_private_key, &encrypted_response)
                .expect("decrypt identity rejection");
        let response: RelayPeerResponse =
            crate::transport::relay_peer::open_peer_plaintext(&decrypted.plaintext)
                .expect("decode identity rejection");
        assert!(matches!(
            response,
            RelayPeerResponse::ManagedContextImportFailed {
                ref code,
                retryable: false,
            } if code == "unauthorized"
        ));
    }

    #[tokio::test]
    async fn managed_slice_activation_confirmation_requires_bound_runtime_identity_and_nonce() {
        let config = DaemonConfig::for_tests();
        let owner_kernel_id = config.daemon_id.clone();
        let owner_public_key = config.relay_public_key.clone();
        let app = Arc::new(Mutex::new(
            DaemonApp::bootstrap(config).expect("test daemon should bootstrap"),
        ));
        let router = Arc::new(CommandRouter::with_interactive_capacity(app, 1));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let peer_harness = ManagedPeerRequestHarness {
            router: &router,
            state: &state,
        };
        let worker_private_key = relay_crypto::generate_private_key_base64();
        let worker_public_key =
            relay_crypto::public_key_from_private_key_base64(&worker_private_key)
                .expect("worker public key");
        state.write().await.begin_managed_slice_relay_activation(
            "slice-1".to_string(),
            "source-kernel-1".to_string(),
            "slice:dev".to_string(),
            worker_public_key.clone(),
            "activation-1".to_string(),
        );
        let request = |activation_nonce: &str| RelayPeerRequest::ConfirmManagedSliceRelayToken {
            slice_id: "slice-1".to_string(),
            owner_kernel_id: owner_kernel_id.clone(),
            worker_kernel_id: "source-kernel-1".to_string(),
            activation_nonce: activation_nonce.to_string(),
        };

        let mut unbound_identity = scoped_kernel_identity(None, u64::MAX);
        unbound_identity.subject = "slice:dev".to_string();
        let unbound = send_managed_peer_request(
            &peer_harness,
            "source-kernel-1",
            &unbound_identity,
            &worker_private_key,
            &owner_public_key,
            request("activation-1"),
        )
        .await;
        assert!(matches!(
            unbound,
            RelayPeerResponse::ManagedSliceRelayTokenFailed {
                ref code,
                retryable: false,
            } if code == "unauthorized"
        ));

        let mut bound_identity =
            scoped_kernel_identity(Some(public_key_thumbprint(&worker_public_key)), u64::MAX);
        bound_identity.subject = "slice:dev".to_string();
        let wrong_nonce = send_managed_peer_request(
            &peer_harness,
            "source-kernel-1",
            &bound_identity,
            &worker_private_key,
            &owner_public_key,
            request("activation-2"),
        )
        .await;
        assert!(matches!(
            wrong_nonce,
            RelayPeerResponse::ManagedSliceRelayTokenFailed {
                ref code,
                retryable: false,
            } if code == "unauthorized"
        ));
        assert!(!state
            .read()
            .await
            .managed_slice_relay_activation_confirmed("slice-1", "activation-1"));

        let confirmed = send_managed_peer_request(
            &peer_harness,
            "source-kernel-1",
            &bound_identity,
            &worker_private_key,
            &owner_public_key,
            request("activation-1"),
        )
        .await;
        assert!(matches!(
            confirmed,
            RelayPeerResponse::ManagedSliceRelayTokenActivated {
                ref slice_id,
                ref activation_nonce,
                relay_peer_protocol_version: RELAY_PEER_PROTOCOL_VERSION,
            } if slice_id == "slice-1" && activation_nonce == "activation-1"
        ));
        assert!(state
            .read()
            .await
            .managed_slice_relay_activation_confirmed("slice-1", "activation-1"));
    }

    #[tokio::test]
    async fn managed_slice_bootstrap_exchange_binds_the_first_worker_key() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind Cloud token fixture");
        let address = listener.local_addr().expect("Cloud token fixture address");
        let fixture = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.expect("accept token request");
                let mut request = Vec::new();
                loop {
                    let mut chunk = [0_u8; 4096];
                    let read = tokio::io::AsyncReadExt::read(&mut stream, &mut chunk)
                        .await
                        .expect("read token request");
                    assert!(read > 0, "token request ended before its body");
                    request.extend_from_slice(&chunk[..read]);
                    let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n")
                    else {
                        continue;
                    };
                    let headers = String::from_utf8_lossy(&request[..header_end]);
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .expect("token request content length");
                    if request.len() >= header_end + 4 + content_length {
                        break;
                    }
                }
                let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
                    serde_json::to_vec(&serde_json::json!({
                        "exp": crate::session::unix_epoch_ms() / 1_000 + 3_600,
                    }))
                    .expect("encode fixture token claims"),
                );
                let body = format!(
                    r#"{{"token":"header.{claims}.signature","expiresAt":"2099-01-01T00:00:00Z"}}"#
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body,
                );
                tokio::io::AsyncWriteExt::write_all(&mut stream, response.as_bytes())
                    .await
                    .expect("write token response");
            }
        });

        let root = std::env::temp_dir().join(format!(
            "chariox-slice-bootstrap-exchange-{}-{}",
            std::process::id(),
            rand::random::<u64>(),
        ));
        let mut config = DaemonConfig::for_tests();
        config = config.with_session_history_root(root.join("sessions"));
        config.user_config.history.operational.path = Some(
            root.join("operational/operational.db")
                .display()
                .to_string(),
        );
        config.user_config.artifacts.operational.root =
            Some(root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.join("artifacts.db").display().to_string());
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        let owner_kernel_id = config.daemon_id.clone();
        let owner_public_key = config.relay_public_key.clone();
        config.cloud_relay = Some(test_cloud_profile(
            format!("http://{address}"),
            config.host_machine_id.clone(),
        ));
        let app = DaemonApp::bootstrap(config).expect("test daemon should bootstrap");
        let state = app.relay_client_state();
        let app = Arc::new(Mutex::new(app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(app, 1));
        let slice = router
            .runtime_state()
            .create_slice(crate::local::CreateSliceRequest {
                source_slice_ref: None,
                name: "bootstrap-exchange".to_string(),
                backend: crate::slice::SliceBackendKind::LocalDocker,
                os: "linux".to_string(),
                display_mode: crate::slice::SliceDisplayMode::Headless,
                display_backend: crate::slice::SliceDisplayBackend::default(),
                workspace_id: None,
                worktree_id: None,
                workspace_mount: None,
                development: None,
                worker_kernel_ref: None,
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                base: Some(crate::local::SliceCreateBase::Clean),
            })
            .await
            .expect("slice should create");
        router
            .runtime_state()
            .mark_slice_starting(
                &slice.id,
                crate::slice::SliceRelayEndpoint {
                    url: "wss://relay.example.test".to_string(),
                    private: false,
                },
            )
            .expect("slice should enter starting state");

        let peer_harness = ManagedPeerRequestHarness {
            router: &router,
            state: &state,
        };
        let worker_kernel_id = slice.worker_kernel_ref.as_str();
        let worker_private_key = relay_crypto::generate_private_key_base64();
        let worker_public_key =
            relay_crypto::public_key_from_private_key_base64(&worker_private_key)
                .expect("worker public key");
        let mut bootstrap_identity = scoped_kernel_identity(None, u64::MAX);
        bootstrap_identity.subject = slice.worker_kernel_ref.clone();

        let conflicting_worker_id = "kernel-conflicting-worker";
        state
            .write()
            .await
            .remember_peer_public_key(conflicting_worker_id, "already-bound-key".to_string());
        let conflicting_private_key = relay_crypto::generate_private_key_base64();
        let rejected = send_managed_peer_request(
            &peer_harness,
            conflicting_worker_id,
            &bootstrap_identity,
            &conflicting_private_key,
            &owner_public_key,
            RelayPeerRequest::RefreshManagedSliceRelayToken {
                slice_id: slice.id.clone(),
                owner_kernel_id: owner_kernel_id.clone(),
                worker_kernel_id: conflicting_worker_id.to_string(),
            },
        )
        .await;
        assert!(matches!(
            rejected,
            RelayPeerResponse::ManagedSliceRelayTokenFailed { .. }
        ));
        assert!(
            router
                .runtime_state()
                .resolve_slice(&slice.id)
                .expect("slice should remain present")
                .worker_kernel_id
                .is_none(),
            "a rejected key claim must not durably bind the slice worker"
        );

        let response = send_managed_peer_request(
            &peer_harness,
            worker_kernel_id,
            &bootstrap_identity,
            &worker_private_key,
            &owner_public_key,
            RelayPeerRequest::RefreshManagedSliceRelayToken {
                slice_id: slice.id.clone(),
                owner_kernel_id,
                worker_kernel_id: worker_kernel_id.to_string(),
            },
        )
        .await;

        assert!(
            matches!(
                &response,
                RelayPeerResponse::ManagedSliceRelayTokenRefreshed {
                    slice_id,
                    relay_peer_protocol_version: RELAY_PEER_PROTOCOL_VERSION,
                    ..
                } if slice_id == &slice.id
            ),
            "unexpected bootstrap exchange response: {response:?}"
        );
        let claimed = router
            .runtime_state()
            .resolve_slice(&slice.id)
            .expect("slice should remain present");
        assert_eq!(claimed.worker_kernel_id.as_deref(), Some(worker_kernel_id));
        assert_eq!(
            state
                .read()
                .await
                .peer_public_key(worker_kernel_id)
                .as_deref(),
            Some(worker_public_key.as_str())
        );

        let replacement_private_key = relay_crypto::generate_private_key_base64();
        let replacement_public_key =
            relay_crypto::public_key_from_private_key_base64(&replacement_private_key)
                .expect("replacement public key");
        let replay = send_managed_peer_request(
            &peer_harness,
            worker_kernel_id,
            &bootstrap_identity,
            &replacement_private_key,
            &owner_public_key,
            RelayPeerRequest::RefreshManagedSliceRelayToken {
                slice_id: slice.id.clone(),
                owner_kernel_id: router.relay_daemon_id(),
                worker_kernel_id: worker_kernel_id.to_string(),
            },
        )
        .await;
        assert!(matches!(
            replay,
            RelayPeerResponse::ManagedSliceRelayTokenFailed {
                retryable: true,
                ..
            }
        ));
        assert_ne!(replacement_public_key, worker_public_key);
        assert_eq!(
            state
                .read()
                .await
                .peer_public_key(worker_kernel_id)
                .as_deref(),
            Some(worker_public_key.as_str())
        );

        fixture.await.expect("Cloud token fixture should finish");
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn managed_context_peer_request_accepts_selected_machine_and_kernel_binding() {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-machine-peer-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let mut config = DaemonConfig::for_tests();
        config = config.with_session_history_root(root.join("sessions"));
        config.user_config.history.operational.path = Some(
            root.join("operational/operational.db")
                .display()
                .to_string(),
        );
        config.user_config.artifacts.operational.root =
            Some(root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.join("artifacts.db").display().to_string());
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        let target_kernel_id = config.daemon_id.clone();
        let target_machine_id = config.host_machine_id.clone();
        config.cloud_relay = Some(test_cloud_profile(
            "http://127.0.0.1:1".to_string(),
            target_machine_id.clone(),
        ));
        let target_public_key = config.relay_public_key.clone();
        let target_key_thumbprint = public_key_thumbprint(&target_public_key);

        let source_private_key = relay_crypto::generate_private_key_base64();
        let source_public_key =
            relay_crypto::public_key_from_private_key_base64(&source_private_key)
                .expect("source public key");
        let source_key_thumbprint = public_key_thumbprint(&source_public_key);
        let source_kernel_id = "source-kernel-1";
        let source_machine_id = "source-machine-test";
        let identity =
            scoped_machine_identity(source_machine_id, Some(source_key_thumbprint.clone()));
        let context_plan = ManagedKernelContextPlan::source_project_for_tests(
            "context-machine-source",
            "realm-1",
            source_kernel_id,
            &source_key_thumbprint,
            "project-machine-source",
        );
        let plan = context_plan.package_binding();
        let app = Arc::new(Mutex::new(
            DaemonApp::bootstrap(config).expect("managed target daemon should bootstrap"),
        ));
        let router = Arc::new(
            CommandRouter::with_interactive_capacity(app, 1).with_managed_kernel_registration(
                ConfirmedManagedKernelRegistration {
                    environment_id: "environment-machine-source".to_string(),
                    machine_id: target_machine_id,
                    kernel_id: target_kernel_id.clone(),
                    context_plan: Some(context_plan),
                },
            ),
        );
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let peer_harness = ManagedPeerRequestHarness {
            router: &router,
            state: &state,
        };
        let request = RelayPeerRequest::ArmManagedContextImport {
            destination: None,
            plan: plan.clone(),
            target_environment_id: "environment-machine-source".to_string(),
            target_kernel_id,
            target_key_thumbprint,
            capability: RelayManagedContextCapability::new("c".repeat(43)),
            archive_sha256: "b".repeat(64),
            archive_size_bytes: 42,
        };

        let mut wrong_machine = identity.clone();
        wrong_machine.subject = "other-machine".to_string();
        let mut wrong_realm = identity.clone();
        wrong_realm.realm_id = "other-realm".to_string();
        let mut wrong_owner = identity.clone();
        wrong_owner.user_id = Some("other-user".to_string());
        let mut wrong_key = identity.clone();
        wrong_key.public_key_thumbprint = Some(public_key_thumbprint("other-key"));
        for (peer_kernel_id, rejected_identity) in [
            ("other-kernel", identity.clone()),
            (source_kernel_id, wrong_machine),
            (source_kernel_id, wrong_realm),
            (source_kernel_id, wrong_owner),
        ] {
            let response = send_managed_peer_request(
                &peer_harness,
                peer_kernel_id,
                &rejected_identity,
                &source_private_key,
                &target_public_key,
                request.clone(),
            )
            .await;
            assert!(matches!(
                response,
                RelayPeerResponse::ManagedContextImportFailed {
                    ref code,
                    retryable: false,
                } if code == "unauthorized"
            ));
        }
        let mismatched_key_request = relay_crypto::encrypt_payload_for_peer(
            &source_private_key,
            &target_public_key,
            &serde_json::to_vec(&request).expect("serialize mismatched-key request"),
        )
        .expect("encrypt mismatched-key request");
        let mismatched_key_outcome = handle_daemon_peer_request(
            &router,
            &state,
            source_kernel_id,
            Some(wrong_key),
            mismatched_key_request,
        )
        .await;
        assert!(matches!(
            mismatched_key_outcome.error,
            Some(ref error) if error.code == "unauthorized" && !error.retryable
        ));
        assert!(mismatched_key_outcome.encrypted_response.is_none());

        let armed = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            request,
        )
        .await;
        let (transfer_id, capability) = match armed {
            RelayPeerResponse::ManagedContextImportArmed {
                transfer_id,
                capability,
                ..
            } => (transfer_id, capability),
            response => panic!("machine-bound arm failed: {response:?}"),
        };
        let begun = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::BeginManagedContextImport {
                transfer_id: transfer_id.clone(),
                capability: capability.clone(),
            },
        )
        .await;
        assert!(matches!(
            begun,
            RelayPeerResponse::ManagedContextImportStatus { ref status }
                if status.transfer_id == transfer_id
                    && status.phase == RelayManagedContextTransferPhase::Receiving
                    && status.accepted_bytes == 0
        ));
        let status = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::GetManagedContextImportStatus {
                transfer_id: transfer_id.clone(),
                capability,
            },
        )
        .await;
        assert!(matches!(
            status,
            RelayPeerResponse::ManagedContextImportStatus { ref status }
                if status.transfer_id == transfer_id
                    && status.phase == RelayManagedContextTransferPhase::Receiving
        ));

        drop(router);
        fs::remove_dir_all(root).expect("remove machine-bound transfer fixture");
    }

    #[test]
    fn disposable_worker_peer_arm_requires_confirmed_home_binding_and_valid_plan() {
        crate::test_support::isolated_env_test!();
        std::thread::Builder::new()
            .name("disposable-worker-peer-arm".to_string())
            .stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("disposable peer arm test runtime")
                    .block_on(
                        disposable_worker_peer_arm_requires_confirmed_home_binding_and_valid_plan_inner(),
                    );
            })
            .expect("disposable peer arm test thread")
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    }

    async fn disposable_worker_peer_arm_requires_confirmed_home_binding_and_valid_plan_inner() {
        let _env_guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-disposable-peer-arm-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let _home_environment = ScopedEnv::set("CHARIOX_HOME", root.as_os_str());
        let source_private_key = relay_crypto::generate_private_key_base64();
        let source_public_key =
            relay_crypto::public_key_from_private_key_base64(&source_private_key)
                .expect("source public key");
        let source_key_thumbprint = public_key_thumbprint(&source_public_key);
        let source_kernel_id = "source-kernel-1";
        let target_machine_id = "worker-machine-peer";
        let target_kernel_id = "disposable-worker-peer";

        let mut config = DaemonConfig::for_tests();
        config.user_config_path = root.join("config.toml");
        config.local_socket_path =
            DaemonConfig::default_local_socket_path(&format!("fixture:{}", root.display()));
        config = config.with_session_history_root(root.join("sessions"));
        config.user_config.history.operational.path = Some(
            root.join("operational/operational.db")
                .display()
                .to_string(),
        );
        config.user_config.artifacts.operational.root =
            Some(root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.join("artifacts.db").display().to_string());
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        config.user_config.credential_vault.path =
            root.join("vault/vault.json").display().to_string();
        config.daemon_id = target_kernel_id.to_string();
        config.host_machine_id = target_machine_id.to_string();
        config.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
        config.accept_remote_leases = true;
        config.remote_lease_capacity = Some(1);
        config.cloud_relay = Some(test_cloud_profile(
            "http://127.0.0.1:1".to_string(),
            target_machine_id.to_string(),
        ));
        config.lease_worker_home_caller = Some(crate::config::LeaseWorkerHomeCaller {
            kernel_id: source_kernel_id.to_string(),
            realm_id: "realm-1".to_string(),
            user_id: "user-1".to_string(),
            relay_public_key: source_public_key.clone(),
        });
        let target_public_key = config.relay_public_key.clone();
        let target_key_thumbprint = public_key_thumbprint(&target_public_key);
        let app = DaemonApp::bootstrap(config).expect("disposable worker should bootstrap");
        let config_projection = app.config_projection_store();
        let enrolled = config_projection.snapshot();
        let app = Arc::new(Mutex::new(app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(app.clone(), 1));
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let peer_harness = ManagedPeerRequestHarness {
            router: &router,
            state: &state,
        };
        let identity = scoped_kernel_identity(Some(source_key_thumbprint.clone()), u64::MAX);
        let context_plan = ManagedKernelContextPlan::source_project_for_tests(
            "context-disposable-peer",
            "realm-1",
            source_kernel_id,
            &source_key_thumbprint,
            "project-disposable-peer",
        );
        let arm_request = |plan: ManagedContextPlanBinding, target_environment_id: &str| {
            RelayPeerRequest::ArmManagedContextImport {
                destination: None,
                plan,
                target_environment_id: target_environment_id.to_string(),
                target_kernel_id: target_kernel_id.to_string(),
                target_key_thumbprint: target_key_thumbprint.clone(),
                capability: RelayManagedContextCapability::new("c".repeat(43)),
                archive_sha256: "b".repeat(64),
                archive_size_bytes: 42,
            }
        };
        let valid_request = arm_request(context_plan.package_binding(), "environment-peer");

        // Until Cloud enrolls the machine, the worker refuses every context import.
        let mut unenrolled = enrolled.clone();
        unenrolled
            .cloud_relay
            .as_mut()
            .expect("lease worker cloud profile")
            .machine_credential = None;
        config_projection.update(unenrolled);
        let unconfirmed = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            valid_request.clone(),
        )
        .await;
        assert!(matches!(
            unconfirmed,
            RelayPeerResponse::ManagedContextImportFailed {
                ref code,
                retryable: false,
            } if code == "kernel_runtime_role_denied"
        ));

        config_projection.update(enrolled);
        let mut wrong_home = identity.clone();
        wrong_home.subject = "other-home-kernel".to_string();
        let wrong_home_response = send_managed_peer_request(
            &peer_harness,
            "other-home-kernel",
            &wrong_home,
            &source_private_key,
            &target_public_key,
            valid_request.clone(),
        )
        .await;
        assert!(matches!(
            wrong_home_response,
            RelayPeerResponse::ManagedContextImportFailed {
                ref code,
                retryable: false,
            } if code == "unauthorized"
        ));

        let mut wrong_realm = identity.clone();
        wrong_realm.realm_id = "other-realm".to_string();
        let wrong_realm_response = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &wrong_realm,
            &source_private_key,
            &target_public_key,
            valid_request.clone(),
        )
        .await;
        assert!(matches!(
            wrong_realm_response,
            RelayPeerResponse::ManagedContextImportFailed {
                ref code,
                retryable: false,
            } if code == "unauthorized"
        ));

        let wrong_private_key = relay_crypto::generate_private_key_base64();
        let wrong_public_key = relay_crypto::public_key_from_private_key_base64(&wrong_private_key)
            .expect("wrong source public key");
        let mut wrong_key = identity.clone();
        wrong_key.public_key_thumbprint = Some(public_key_thumbprint(&wrong_public_key));
        let wrong_key_response = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &wrong_key,
            &wrong_private_key,
            &target_public_key,
            valid_request.clone(),
        )
        .await;
        assert!(matches!(
            wrong_key_response,
            RelayPeerResponse::ManagedContextImportFailed {
                ref code,
                retryable: false,
            } if code == "unauthorized"
        ));

        let invalid_target = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            arm_request(context_plan.package_binding(), " "),
        )
        .await;
        assert!(
            matches!(
                &invalid_target,
                RelayPeerResponse::ManagedContextImportFailed {
                    code,
                    retryable: false,
                } if code == "invalid_request"
            ),
            "invalid target arm response: {invalid_target:?}"
        );

        let mut invalid_digest = context_plan.package_binding();
        invalid_digest.plan_digest = "not-a-digest".to_string();
        let invalid_digest_response = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            arm_request(invalid_digest, "environment-peer"),
        )
        .await;
        assert!(
            matches!(
                &invalid_digest_response,
                RelayPeerResponse::ManagedContextImportFailed {
                    code,
                    retryable: false,
                } if code == "invalid_managed_context"
            ),
            "invalid digest arm response: {invalid_digest_response:?}"
        );

        let armed = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            valid_request,
        )
        .await;
        assert!(matches!(
            armed,
            RelayPeerResponse::ManagedContextImportArmed { .. }
        ));
        drop(router);
        drop(app);
        fs::remove_dir_all(root).expect("remove disposable peer arm fixture");
    }

    #[test]
    fn managed_context_failure_projection_does_not_expose_internal_details() {
        let error = crate::error::DaemonError::ManagedContext {
            code: "invalid_managed_context",
            operation: "import fixture",
            message: "/private/workspace/path and git stderr canary".to_string(),
            retryable: false,
        };
        let response = managed_context_failure_response(&error);
        let serialized = serde_json::to_string(&response).expect("serialize failure response");
        assert!(serialized.contains("invalid_managed_context"));
        assert!(!serialized.contains("/private/workspace/path"));
        assert!(!serialized.contains("git stderr canary"));
    }

    #[test]
    fn encrypted_managed_context_peer_transfer_imports_repository_kernel_context_and_vault() {
        crate::test_support::isolated_env_test!();
        std::thread::Builder::new()
            .name("managed-context-peer-transfer".to_string())
            .stack_size(32 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("managed context test runtime")
                    .block_on(async {
                        for source_subject_kind in
                            [RelaySubjectKind::Kernel, RelaySubjectKind::Machine]
                        {
                            encrypted_managed_context_peer_transfer_imports_repository_kernel_context_and_vault_inner(
                                source_subject_kind,
                            )
                            .await;
                        }
                    });
            })
            .expect("managed context test thread")
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    }

    async fn encrypted_managed_context_peer_transfer_imports_repository_kernel_context_and_vault_inner(
        source_subject_kind: RelaySubjectKind,
    ) {
        let _env_guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-peer-import-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let repository = root.join("source-repository");
        fs::create_dir_all(&repository).expect("create source repository");
        git(&repository, &["init", "-b", "main"]);
        git(
            &repository,
            &["config", "user.email", "tests@chariox.local"],
        );
        git(&repository, &["config", "user.name", "Chariox Tests"]);
        fs::write(repository.join("tracked.txt"), "managed context\n").expect("write source file");
        git(&repository, &["add", "tracked.txt"]);
        git(&repository, &["commit", "-m", "initial"]);
        let archive_path = root.join("development.tar.gz");
        let exported = export_development_context(DevelopmentContextExportRequest {
            project_id: "project-managed-peer".to_string(),
            repositories: vec![DevelopmentRepositorySelection {
                workspace_id: "workspace-primary".to_string(),
                worktree_id: None,
                worktree_path: repository.clone(),
                role: DevelopmentRepositoryRole::Primary,
            }],
            archive_path: archive_path.clone(),
        })
        .expect("export managed peer context");

        let source_private_key = relay_crypto::generate_private_key_base64();
        let source_public_key =
            relay_crypto::public_key_from_private_key_base64(&source_private_key)
                .expect("source public key");
        let source_key_thumbprint = public_key_thumbprint(&source_public_key);
        let source_kernel_id = "source-kernel-1";
        let identity = match source_subject_kind {
            RelaySubjectKind::Kernel => {
                scoped_kernel_identity(Some(source_key_thumbprint.clone()), u64::MAX)
            }
            RelaySubjectKind::Machine => {
                scoped_machine_identity("source-machine-test", Some(source_key_thumbprint.clone()))
            }
            _ => unreachable!("managed context test source must be a daemon identity"),
        };
        let context_id = "context-managed-peer".to_string();
        let transfer_state_path = root.join("kernel/managed-context-transfers/state.json");
        let retirement_state_backup = transfer_state_path.with_extension("retirement-backup");
        let (cloud_api_url, completion_fixture) =
            context_completion_fixture(transfer_state_path.clone());

        let mut config = DaemonConfig::for_tests();
        config = config.with_session_history_root(root.join("sessions"));
        config.user_config.history.operational.path = Some(
            root.join("operational/operational.db")
                .display()
                .to_string(),
        );
        config.user_config.artifacts.operational.root =
            Some(root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.join("artifacts.db").display().to_string());
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        let target_kernel_id = config.daemon_id.clone();
        let target_machine_id = config.host_machine_id.clone();
        config.cloud_relay = Some(test_cloud_profile(cloud_api_url, target_machine_id.clone()));
        let restart_config = config.clone();
        let target_public_key = config.relay_public_key.clone();
        let target_private_key = config.relay_private_key.clone();
        let target_key_thumbprint = public_key_thumbprint(&target_public_key);
        let context_plan = ManagedKernelContextPlan::source_project_for_tests(
            &context_id,
            "realm-1",
            source_kernel_id,
            &source_key_thumbprint,
            "project-managed-peer",
        );
        let plan_binding = context_plan.package_binding();
        let plan_digest = plan_binding.plan_digest.clone();
        let app = Arc::new(Mutex::new(
            DaemonApp::bootstrap(config).expect("managed target daemon should bootstrap"),
        ));
        let router = Arc::new(
            CommandRouter::with_interactive_capacity(app.clone(), 1)
                .with_managed_kernel_registration(ConfirmedManagedKernelRegistration {
                    environment_id: "environment-managed-1".to_string(),
                    machine_id: target_machine_id.clone(),
                    kernel_id: target_kernel_id.clone(),
                    context_plan: Some(context_plan),
                }),
        );
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let peer_harness = ManagedPeerRequestHarness {
            router: &router,
            state: &state,
        };
        let source_vault_path = root.join("source-vault.json");
        let target_vault_path = root.join("target-vault.json");
        let capability_root = root.join("target-capabilities");
        let _capability_env = ScopedEnv::set(
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            capability_root.as_os_str(),
        );
        let _vault_env =
            ScopedEnv::set("CHARIOX_MANAGED_VAULT_PATH", target_vault_path.as_os_str());
        unlock_chariox_encrypted_vault(
            &source_vault_path,
            "managed-peer-passphrase",
            VaultUnlockLease::KernelShutdown,
        )
        .expect("unlock source Vault");
        crate::secret::set_chariox_encrypted_vault_secret_for_test(
            source_vault_path.clone(),
            "managed-peer",
            "token",
            "managed-peer-secret-canary",
        )
        .expect("store source Vault canary");
        let transferred_vault = export_transferred_vault_snapshot(
            &source_vault_path,
            &context_id,
            source_kernel_id,
            &source_private_key,
            &target_kernel_id,
            &target_public_key,
        )
        .expect("export transferred Vault");
        let payload = KernelContextPayload {
            schema_version: crate::managed_context::kernel::KERNEL_CONTEXT_SCHEMA_VERSION,
            context_id: context_id.clone(),
            source_kernel_id: source_kernel_id.to_string(),
            source_key_thumbprint: source_key_thumbprint.clone(),
            target_kernel_id: target_kernel_id.clone(),
            target_key_thumbprint: target_key_thumbprint.clone(),
            compatibility: KernelContextCompatibility {
                source_kernel_version: env!("CARGO_PKG_VERSION").to_string(),
                local_daemon_protocol_version: crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                relay_peer_protocol_version: RELAY_PEER_PROTOCOL_VERSION,
            },
            extensions: Vec::new(),
            dependencies: Vec::new(),
            vault: Some(transferred_vault),
        };
        let snapshot_sha256 = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&payload).expect("serialize kernel payload"))
        );
        let kernel_context = KernelContextSnapshot {
            payload,
            snapshot_sha256: snapshot_sha256.clone(),
        };
        let package = export_managed_context_package(ManagedContextPackageExportRequest {
            plan: plan_binding,
            target_environment_id: "environment-managed-1".to_string(),
            source_kernel_id: source_kernel_id.to_string(),
            source_key_thumbprint: source_key_thumbprint.clone(),
            target_kernel_id: target_kernel_id.clone(),
            target_key_thumbprint: target_key_thumbprint.clone(),
            development: ManagedContextPackageDevelopment::FromSource {
                archives: vec![
                    crate::managed_context::package::ManagedContextPackageDevelopmentArchive {
                        archive_path: archive_path.clone(),
                        archive_sha256: exported.archive_sha256.clone(),
                    },
                ],
            },
            kernel_context: ManagedContextPackageKernel::FromKernel(Box::new(kernel_context)),
            provider_accounts: ManagedContextPackageProviderAccounts::None,
            git_credentials:
                crate::managed_context::package::ManagedContextPackageGitCredentials::None,
            event_connections: Default::default(),
            package_path: root.join("context.chariox"),
        })
        .expect("compose managed context package");

        let wrong_context_error = router
            .relay_arm_managed_context_import(
                crate::runtime::router::RelayManagedContextArmRequest {
                    destination: None,
                    identity: identity.clone(),
                    source_kernel_id: source_kernel_id.to_string(),
                    plan: {
                        let mut wrong_plan = package.plan.clone();
                        wrong_plan.context_id = "wrong-context".to_string();
                        wrong_plan
                    },
                    target_environment_id: "environment-managed-1".to_string(),
                    target_kernel_id: target_kernel_id.clone(),
                    target_key_thumbprint: target_key_thumbprint.clone(),
                    capability: "w".repeat(43),
                    archive_sha256: package.package_sha256.clone(),
                    archive_size_bytes: package.package_size_bytes,
                },
            )
            .await
            .expect_err("Cloud context ID must bind the import");
        assert!(matches!(
            wrong_context_error,
            DaemonError::ManagedContext {
                code: "unauthorized",
                ..
            }
        ));
        let mut wrong_source_identity = identity.clone();
        wrong_source_identity.subject = "other-source-kernel".to_string();
        let wrong_source_error = router
            .relay_arm_managed_context_import(
                crate::runtime::router::RelayManagedContextArmRequest {
                    destination: None,
                    identity: wrong_source_identity,
                    source_kernel_id: source_kernel_id.to_string(),
                    plan: package.plan.clone(),
                    target_environment_id: "environment-managed-1".to_string(),
                    target_kernel_id: target_kernel_id.clone(),
                    target_key_thumbprint: target_key_thumbprint.clone(),
                    capability: "w".repeat(43),
                    archive_sha256: package.package_sha256.clone(),
                    archive_size_bytes: package.package_size_bytes,
                },
            )
            .await
            .expect_err("Cloud source kernel must bind the import");
        assert!(matches!(
            wrong_source_error,
            DaemonError::ManagedContext {
                code: "unauthorized",
                ..
            }
        ));

        let armed = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::ArmManagedContextImport {
                destination: None,
                plan: package.plan.clone(),
                target_environment_id: "environment-managed-1".to_string(),
                target_kernel_id: target_kernel_id.clone(),
                target_key_thumbprint: target_key_thumbprint.clone(),
                capability: RelayManagedContextCapability::new("c".repeat(43)),
                archive_sha256: package.package_sha256.clone(),
                archive_size_bytes: package.package_size_bytes,
            },
        )
        .await;
        let (transfer_id, capability, max_chunk_bytes) = match armed {
            RelayPeerResponse::ManagedContextImportArmed {
                transfer_id,
                capability,
                max_chunk_bytes,
                relay_peer_protocol_version,
                ..
            } => {
                assert_eq!(relay_peer_protocol_version, RELAY_PEER_PROTOCOL_VERSION);
                (transfer_id, capability.into_inner(), max_chunk_bytes)
            }
            response => panic!("unexpected arm response: {response:?}"),
        };
        send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::BeginManagedContextImport {
                transfer_id: transfer_id.clone(),
                capability: RelayManagedContextCapability::new(capability.clone()),
            },
        )
        .await;
        let archive = fs::read(&package.package_path).expect("read exported package");
        let mut offset = 0_u64;
        for chunk in archive.chunks(max_chunk_bytes) {
            send_managed_peer_request(
                &peer_harness,
                source_kernel_id,
                &identity,
                &source_private_key,
                &target_public_key,
                RelayPeerRequest::UploadManagedContextChunk {
                    transfer_id: transfer_id.clone(),
                    capability: RelayManagedContextCapability::new(capability.clone()),
                    offset,
                    data_base64: RelayManagedContextChunk::new(
                        base64::engine::general_purpose::STANDARD.encode(chunk),
                    ),
                    chunk_sha256: format!("{:x}", Sha256::digest(chunk)),
                },
            )
            .await;
            offset += chunk.len() as u64;
        }
        let unavailable = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::FinalizeManagedContextImport {
                transfer_id: transfer_id.clone(),
                capability: RelayManagedContextCapability::new(capability.clone()),
            },
        )
        .await;
        assert!(matches!(
            unavailable,
            RelayPeerResponse::ManagedContextImportFailed {
                ref code,
                retryable: true,
            } if code == "managed_context_cloud_completion_unavailable"
        ));
        let projects = router.runtime_state().list_projects("user-1", true).await;
        assert!(
            projects
                .iter()
                .any(|project| project.id() == "project-managed-peer"),
            "managed-context import must publish its Project before Cloud can expose readiness"
        );
        let completed = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::FinalizeManagedContextImport {
                transfer_id: transfer_id.clone(),
                capability: RelayManagedContextCapability::new(capability.clone()),
            },
        )
        .await;
        let receipt = match completed {
            RelayPeerResponse::ManagedContextImportStatus { status } => {
                assert_eq!(status.phase, RelayManagedContextTransferPhase::Consumed);
                assert_eq!(status.accepted_bytes, archive.len() as u64);
                status.receipt.expect("completed import receipt")
            }
            response => panic!("unexpected finalize response: {response:?}"),
        };
        assert_eq!(receipt.transfer_id, transfer_id);
        assert_eq!(receipt.plan_digest, plan_digest);
        assert!(matches!(
            receipt.kernel_context,
            crate::transport::relay_peer::RelayManagedKernelContextImportReceipt::FromKernel {
                snapshot_sha256: ref imported_snapshot_sha256,
                extension_count: 0,
                dependency_count: 0,
                ..
            } if imported_snapshot_sha256 == &snapshot_sha256
        ));
        assert!(capability_root.join("kernel-context-import.json").is_file());
        assert_eq!(
            crate::secret::get_chariox_encrypted_vault_secret_for_test(
                target_vault_path.clone(),
                "managed-peer",
                "token",
            )
            .expect("read imported Vault canary"),
            "managed-peer-secret-canary"
        );
        let crate::transport::relay_peer::RelayManagedDevelopmentContextImportReceipt::FromSource {
            projects,
        } = receipt.development
        else {
            panic!("selected development context became Empty")
        };
        assert_eq!(projects.len(), 1);
        let crate::transport::relay_peer::RelayManagedContextImportedProject {
            project_id,
            repositories,
            ..
        } = projects.into_iter().next().unwrap();
        assert_eq!(project_id, "project-managed-peer");
        assert_eq!(repositories.len(), 1);
        assert_eq!(
            fs::read_to_string(
                std::path::Path::new(&repositories[0].destination_path).join("tracked.txt")
            )
            .expect("read imported repository file"),
            "managed context\n"
        );
        let replayed = send_managed_peer_request(
            &peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::FinalizeManagedContextImport {
                transfer_id,
                capability: RelayManagedContextCapability::new(capability),
            },
        )
        .await;
        assert!(matches!(
            replayed,
            RelayPeerResponse::ManagedContextImportStatus {
                status: crate::transport::relay_peer::RelayManagedContextTransferStatus {
                    phase: RelayManagedContextTransferPhase::Consumed,
                    ..
                }
            }
        ));

        let terminal_context_id = "context-managed-peer-terminal".to_string();
        let terminal_archive_path = root.join("terminal-development.tar.gz");
        let terminal_exported = export_development_context(DevelopmentContextExportRequest {
            project_id: "project-managed-peer-terminal".to_string(),
            repositories: vec![DevelopmentRepositorySelection {
                workspace_id: "workspace-primary".to_string(),
                worktree_id: None,
                worktree_path: repository,
                role: DevelopmentRepositoryRole::Primary,
            }],
            archive_path: terminal_archive_path.clone(),
        })
        .expect("export terminal managed peer context");
        let terminal_capability_root = root.join("terminal-capabilities");
        let terminal_vault_path = root.join("terminal-vault.json");
        let terminal_vault_envelope_path = terminal_vault_path.with_file_name(format!(
            "terminal-vault.json.managed-context-key-{:x}.json",
            Sha256::digest(target_kernel_id.as_bytes())
        ));
        let _terminal_capability_env = ScopedEnv::set(
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            terminal_capability_root.as_os_str(),
        );
        let _terminal_vault_env = ScopedEnv::set(
            "CHARIOX_MANAGED_VAULT_PATH",
            terminal_vault_path.as_os_str(),
        );
        let terminal_plan = ManagedKernelContextPlan::source_project_for_tests(
            &terminal_context_id,
            "realm-1",
            source_kernel_id,
            &source_key_thumbprint,
            "project-managed-peer-terminal",
        );
        let terminal_plan_binding = terminal_plan.package_binding();
        let terminal_plan_digest = terminal_plan_binding.plan_digest.clone();
        let terminal_vault = export_transferred_vault_snapshot(
            &source_vault_path,
            &terminal_context_id,
            source_kernel_id,
            &source_private_key,
            &target_kernel_id,
            &target_public_key,
        )
        .expect("export terminal transferred Vault");
        let terminal_payload = KernelContextPayload {
            schema_version: crate::managed_context::kernel::KERNEL_CONTEXT_SCHEMA_VERSION,
            context_id: terminal_context_id.clone(),
            source_kernel_id: source_kernel_id.to_string(),
            source_key_thumbprint: source_key_thumbprint.clone(),
            target_kernel_id: target_kernel_id.clone(),
            target_key_thumbprint: target_key_thumbprint.clone(),
            compatibility: KernelContextCompatibility {
                source_kernel_version: env!("CARGO_PKG_VERSION").to_string(),
                local_daemon_protocol_version: crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                relay_peer_protocol_version: RELAY_PEER_PROTOCOL_VERSION,
            },
            extensions: Vec::new(),
            dependencies: Vec::new(),
            vault: Some(terminal_vault),
        };
        let terminal_snapshot_sha256 = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&terminal_payload).expect("serialize terminal kernel payload")
            )
        );
        let terminal_package = export_managed_context_package(ManagedContextPackageExportRequest {
            plan: terminal_plan_binding,
            target_environment_id: "environment-managed-1".to_string(),
            source_kernel_id: source_kernel_id.to_string(),
            source_key_thumbprint: source_key_thumbprint.clone(),
            target_kernel_id: target_kernel_id.clone(),
            target_key_thumbprint: target_key_thumbprint.clone(),
            development: ManagedContextPackageDevelopment::FromSource {
                archives: vec![
                    crate::managed_context::package::ManagedContextPackageDevelopmentArchive {
                        archive_path: terminal_archive_path,
                        archive_sha256: terminal_exported.archive_sha256,
                    },
                ],
            },
            kernel_context: ManagedContextPackageKernel::FromKernel(Box::new(
                KernelContextSnapshot {
                    payload: terminal_payload,
                    snapshot_sha256: terminal_snapshot_sha256,
                },
            )),
            provider_accounts: ManagedContextPackageProviderAccounts::None,
            git_credentials:
                crate::managed_context::package::ManagedContextPackageGitCredentials::None,
            event_connections: Default::default(),
            package_path: root.join("terminal-context.chariox"),
        })
        .expect("compose terminal managed context package");
        let terminal_router = Arc::new(
            CommandRouter::with_interactive_capacity(app.clone(), 1)
                .with_managed_kernel_registration(ConfirmedManagedKernelRegistration {
                    environment_id: "environment-managed-1".to_string(),
                    machine_id: target_machine_id.clone(),
                    kernel_id: target_kernel_id.clone(),
                    context_plan: Some(terminal_plan),
                }),
        );
        let terminal_peer_harness = ManagedPeerRequestHarness {
            router: &terminal_router,
            state: &state,
        };
        let terminal_armed = send_managed_peer_request(
            &terminal_peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::ArmManagedContextImport {
                destination: None,
                plan: terminal_package.plan.clone(),
                target_environment_id: "environment-managed-1".to_string(),
                target_kernel_id: target_kernel_id.clone(),
                target_key_thumbprint: target_key_thumbprint.clone(),
                capability: RelayManagedContextCapability::new("t".repeat(43)),
                archive_sha256: terminal_package.package_sha256.clone(),
                archive_size_bytes: terminal_package.package_size_bytes,
            },
        )
        .await;
        let (terminal_transfer_id, terminal_capability, terminal_max_chunk_bytes) =
            match terminal_armed {
                RelayPeerResponse::ManagedContextImportArmed {
                    transfer_id,
                    capability,
                    max_chunk_bytes,
                    ..
                } => (transfer_id, capability.into_inner(), max_chunk_bytes),
                response => panic!("unexpected terminal arm response: {response:?}"),
            };
        send_managed_peer_request(
            &terminal_peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::BeginManagedContextImport {
                transfer_id: terminal_transfer_id.clone(),
                capability: RelayManagedContextCapability::new(terminal_capability.clone()),
            },
        )
        .await;
        let terminal_archive =
            fs::read(&terminal_package.package_path).expect("read terminal package");
        let mut terminal_offset = 0_u64;
        for chunk in terminal_archive.chunks(terminal_max_chunk_bytes) {
            send_managed_peer_request(
                &terminal_peer_harness,
                source_kernel_id,
                &identity,
                &source_private_key,
                &target_public_key,
                RelayPeerRequest::UploadManagedContextChunk {
                    transfer_id: terminal_transfer_id.clone(),
                    capability: RelayManagedContextCapability::new(terminal_capability.clone()),
                    offset: terminal_offset,
                    data_base64: RelayManagedContextChunk::new(
                        base64::engine::general_purpose::STANDARD.encode(chunk),
                    ),
                    chunk_sha256: format!("{:x}", Sha256::digest(chunk)),
                },
            )
            .await;
            terminal_offset += chunk.len() as u64;
        }
        let retirement_unavailable = send_managed_peer_request(
            &terminal_peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::FinalizeManagedContextImport {
                transfer_id: terminal_transfer_id.clone(),
                capability: RelayManagedContextCapability::new(terminal_capability.clone()),
            },
        )
        .await;
        assert!(matches!(
            retirement_unavailable,
            RelayPeerResponse::ManagedContextImportFailed {
                ref code,
                retryable: true,
            } if code == "managed_context_import_unavailable"
        ));
        assert!(!terminal_capability_root.exists());
        assert!(!terminal_vault_path.exists());
        assert!(!terminal_vault_envelope_path.exists());
        fs::remove_dir(&transfer_state_path).expect("remove blocked transfer state path");
        fs::rename(&retirement_state_backup, &transfer_state_path)
            .expect("restore transfer state after retirement failure");

        let terminal = send_managed_peer_request(
            &terminal_peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::FinalizeManagedContextImport {
                transfer_id: terminal_transfer_id.clone(),
                capability: RelayManagedContextCapability::new(terminal_capability.clone()),
            },
        )
        .await;
        assert!(matches!(
            terminal,
            RelayPeerResponse::ManagedContextImportFailed {
                ref code,
                retryable: false,
            } if code == "managed_context_cloud_completion_rejected"
        ));
        assert!(!terminal_capability_root.exists());
        assert!(!terminal_vault_path.exists());
        assert!(!terminal_vault_envelope_path.exists());
        let projects = terminal_router
            .runtime_state()
            .list_projects("user-1", true)
            .await;
        assert!(
            projects
                .iter()
                .all(|project| project.id() != "project-managed-peer-terminal"),
            "terminal Cloud rejection must roll back its provisional managed-context Project"
        );
        assert!(
            projects
                .iter()
                .any(|project| project.id() == "project-managed-peer"),
            "terminal rollback must preserve a Project from an earlier completed import"
        );
        let terminal_replay = send_managed_peer_request(
            &terminal_peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::GetManagedContextImportStatus {
                transfer_id: terminal_transfer_id.clone(),
                capability: RelayManagedContextCapability::new(terminal_capability.clone()),
            },
        )
        .await;
        assert!(matches!(
            terminal_replay,
            RelayPeerResponse::ManagedContextImportFailed {
                ref code,
                retryable: false,
            } if code == "managed_context_cloud_completion_rejected"
        ));
        drop(terminal_router);
        let reopened = crate::managed_context::transfer::ManagedContextTransferStore::open(
            root.join("kernel/managed-context-transfers"),
        )
        .expect("reopen managed context transfer store");
        let reopened_status = reopened
            .get_status(
                &terminal_transfer_id,
                &terminal_capability,
                &crate::managed_context::transfer::ManagedContextTransferCaller {
                    target_destination: None,
                    kernel_id: source_kernel_id.to_string(),
                    key_thumbprint: source_key_thumbprint.clone(),
                    owner_user_id: identity.user_id.clone().expect("source owner"),
                    realm_id: identity.realm_id.clone(),
                    target_environment_id: Some("environment-managed-1".to_string()),
                    target_kernel_id: target_kernel_id.clone(),
                    target_key_thumbprint: target_key_thumbprint.clone(),
                },
                crate::session::unix_epoch_ms(),
            )
            .expect("read reopened terminal transfer");
        assert_eq!(
            reopened_status.phase,
            crate::managed_context::transfer::ManagedContextTransferPhase::Failed
        );
        assert_eq!(
            reopened_status.failure_code.as_deref(),
            Some("managed_context_cloud_completion_rejected")
        );
        assert!(!terminal_capability_root.exists());
        assert!(!terminal_vault_path.exists());
        assert!(!terminal_vault_envelope_path.exists());

        let completion_requests = completion_fixture.join().expect("Cloud completion fixture");
        assert_eq!(completion_requests.len(), 4);
        assert_eq!(completion_requests[0], completion_requests[1]);
        let completion_request = &completion_requests[1];
        assert_eq!(completion_request["accountId"], "account-1");
        assert_eq!(completion_request["environmentId"], "environment-managed-1");
        assert_eq!(completion_request["machineId"], target_machine_id);
        assert_eq!(completion_request["kernelId"], target_kernel_id);
        assert_eq!(
            completion_request["machineCredential"],
            test_machine_credential()
        );
        assert_eq!(completion_request["contextId"], context_id);
        assert_eq!(completion_request["planDigest"], plan_digest);
        assert_eq!(
            completion_request["contextManifestDigest"],
            format!("sha256:{}", receipt.receipt_sha256)
        );
        assert_eq!(completion_requests[2]["contextId"], terminal_context_id);
        assert_eq!(completion_requests[2]["planDigest"], terminal_plan_digest);
        assert_eq!(completion_requests[2], completion_requests[3]);

        let recovery_context_id = "context-managed-peer-recovery".to_string();
        let recovery_capability_root = root.join("recovery-capabilities");
        let recovery_vault_path = root.join("recovery-vault.json");
        let recovery_vault_envelope_path = recovery_vault_path.with_file_name(format!(
            "recovery-vault.json.managed-context-key-{:x}.json",
            Sha256::digest(target_kernel_id.as_bytes())
        ));
        let _recovery_capability_env = ScopedEnv::set(
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            recovery_capability_root.as_os_str(),
        );
        let _recovery_vault_env = ScopedEnv::set(
            "CHARIOX_MANAGED_VAULT_PATH",
            recovery_vault_path.as_os_str(),
        );
        let recovery_plan = ManagedKernelContextPlan::source_project_for_tests(
            &recovery_context_id,
            "realm-1",
            source_kernel_id,
            &source_key_thumbprint,
            "project-managed-peer",
        );
        let recovery_plan_binding = recovery_plan.package_binding();
        let recovery_vault = export_transferred_vault_snapshot(
            &source_vault_path,
            &recovery_context_id,
            source_kernel_id,
            &source_private_key,
            &target_kernel_id,
            &target_public_key,
        )
        .expect("export recovery transferred Vault");
        let recovery_payload = KernelContextPayload {
            schema_version: crate::managed_context::kernel::KERNEL_CONTEXT_SCHEMA_VERSION,
            context_id: recovery_context_id.clone(),
            source_kernel_id: source_kernel_id.to_string(),
            source_key_thumbprint: source_key_thumbprint.clone(),
            target_kernel_id: target_kernel_id.clone(),
            target_key_thumbprint: target_key_thumbprint.clone(),
            compatibility: KernelContextCompatibility {
                source_kernel_version: env!("CARGO_PKG_VERSION").to_string(),
                local_daemon_protocol_version: crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                relay_peer_protocol_version: RELAY_PEER_PROTOCOL_VERSION,
            },
            extensions: Vec::new(),
            dependencies: Vec::new(),
            vault: Some(recovery_vault),
        };
        let recovery_snapshot_sha256 = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&recovery_payload).expect("serialize recovery kernel payload")
            )
        );
        let recovery_package = export_managed_context_package(ManagedContextPackageExportRequest {
            plan: recovery_plan_binding,
            target_environment_id: "environment-managed-1".to_string(),
            source_kernel_id: source_kernel_id.to_string(),
            source_key_thumbprint: source_key_thumbprint.clone(),
            target_kernel_id: target_kernel_id.clone(),
            target_key_thumbprint: target_key_thumbprint.clone(),
            development: ManagedContextPackageDevelopment::FromSource {
                archives: vec![
                    crate::managed_context::package::ManagedContextPackageDevelopmentArchive {
                        archive_path: root.join("development.tar.gz"),
                        archive_sha256: exported.archive_sha256,
                    },
                ],
            },
            kernel_context: ManagedContextPackageKernel::FromKernel(Box::new(
                KernelContextSnapshot {
                    payload: recovery_payload,
                    snapshot_sha256: recovery_snapshot_sha256,
                },
            )),
            provider_accounts: ManagedContextPackageProviderAccounts::None,
            git_credentials:
                crate::managed_context::package::ManagedContextPackageGitCredentials::None,
            event_connections: Default::default(),
            package_path: root.join("recovery-context.chariox"),
        })
        .expect("compose recovery managed context package");
        let recovery_router = Arc::new(
            CommandRouter::with_interactive_capacity(app.clone(), 1)
                .with_managed_kernel_registration(ConfirmedManagedKernelRegistration {
                    environment_id: "environment-managed-1".to_string(),
                    machine_id: target_machine_id.clone(),
                    kernel_id: target_kernel_id.clone(),
                    context_plan: Some(recovery_plan.clone()),
                }),
        );
        let recovery_peer_harness = ManagedPeerRequestHarness {
            router: &recovery_router,
            state: &state,
        };
        let recovery_armed = send_managed_peer_request(
            &recovery_peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::ArmManagedContextImport {
                destination: None,
                plan: recovery_package.plan.clone(),
                target_environment_id: "environment-managed-1".to_string(),
                target_kernel_id: target_kernel_id.clone(),
                target_key_thumbprint: target_key_thumbprint.clone(),
                capability: RelayManagedContextCapability::new("r".repeat(43)),
                archive_sha256: recovery_package.package_sha256.clone(),
                archive_size_bytes: recovery_package.package_size_bytes,
            },
        )
        .await;
        let (recovery_transfer_id, recovery_capability, recovery_max_chunk_bytes) =
            match recovery_armed {
                RelayPeerResponse::ManagedContextImportArmed {
                    transfer_id,
                    capability,
                    max_chunk_bytes,
                    ..
                } => (transfer_id, capability.into_inner(), max_chunk_bytes),
                response => panic!("unexpected recovery arm response: {response:?}"),
            };
        send_managed_peer_request(
            &recovery_peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::BeginManagedContextImport {
                transfer_id: recovery_transfer_id.clone(),
                capability: RelayManagedContextCapability::new(recovery_capability.clone()),
            },
        )
        .await;
        let recovery_archive =
            fs::read(&recovery_package.package_path).expect("read recovery package");
        let mut recovery_offset = 0_u64;
        for chunk in recovery_archive.chunks(recovery_max_chunk_bytes) {
            send_managed_peer_request(
                &recovery_peer_harness,
                source_kernel_id,
                &identity,
                &source_private_key,
                &target_public_key,
                RelayPeerRequest::UploadManagedContextChunk {
                    transfer_id: recovery_transfer_id.clone(),
                    capability: RelayManagedContextCapability::new(recovery_capability.clone()),
                    offset: recovery_offset,
                    data_base64: RelayManagedContextChunk::new(
                        base64::engine::general_purpose::STANDARD.encode(chunk),
                    ),
                    chunk_sha256: format!("{:x}", Sha256::digest(chunk)),
                },
            )
            .await;
            recovery_offset += chunk.len() as u64;
        }
        let recovery_caller = crate::managed_context::transfer::ManagedContextTransferCaller {
            target_destination: None,
            kernel_id: source_kernel_id.to_string(),
            key_thumbprint: source_key_thumbprint.clone(),
            owner_user_id: identity.user_id.clone().expect("source owner"),
            realm_id: identity.realm_id.clone(),
            target_environment_id: Some("environment-managed-1".to_string()),
            target_kernel_id: target_kernel_id.clone(),
            target_key_thumbprint: target_key_thumbprint.clone(),
        };
        let recovery_store = {
            let guard = app.clone().lock_owned().await;
            guard.managed_context_transfer_store()
        };
        let recovery_ready = match recovery_store
            .prepare_and_claim_import(
                &recovery_transfer_id,
                &recovery_capability,
                &recovery_caller,
                crate::session::unix_epoch_ms(),
            )
            .expect("claim recovery import before simulated crash")
        {
            crate::managed_context::transfer::ManagedContextImportClaim::Claimed(ready) => ready,
            other => panic!("unexpected recovery claim: {other:?}"),
        };
        apply_managed_context_package(ManagedContextPackageApplicationRequest {
            transfer_id: recovery_ready.transfer_id,
            package_path: recovery_ready.archive_path,
            expected_package_sha256: recovery_ready.archive_sha256,
            expected_binding: ManagedContextPackageBinding {
                plan: recovery_ready.plan,
                target_environment_id: recovery_ready.target_environment_id,
                source_kernel_id: recovery_ready.source_kernel_id,
                source_key_thumbprint: recovery_ready.source_key_thumbprint,
                target_kernel_id: recovery_ready.target_kernel_id,
                target_key_thumbprint: recovery_ready.target_key_thumbprint,
            },
            development_destination_root: recovery_ready.destination_root,
            target_private_key,
            context_import_target: None,
            provider_account_target: None,
            git_credential_target: None,
            event_connection_target: None,
        })
        .expect("publish recovery context before simulated crash");
        recovery_store
            .release_import(&recovery_transfer_id)
            .expect("release recovery owner for simulated crash");
        assert!(recovery_capability_root.exists());
        assert!(recovery_vault_path.exists());
        assert!(recovery_vault_envelope_path.exists());
        drop(recovery_store);
        drop(recovery_router);
        drop(router);
        drop(reopened);
        drop(app);

        let mismatched_plan = ManagedKernelContextPlan::source_project_for_tests(
            "context-managed-peer-rebound",
            "realm-1",
            source_kernel_id,
            &source_key_thumbprint,
            "project-managed-peer",
        );
        let restarted_app = Arc::new(Mutex::new(
            DaemonApp::bootstrap(restart_config)
                .expect("managed target daemon should reopen interrupted import"),
        ));
        let restarted_router = Arc::new(
            CommandRouter::with_interactive_capacity(restarted_app.clone(), 1)
                .with_managed_kernel_registration(ConfirmedManagedKernelRegistration {
                    environment_id: "environment-managed-1".to_string(),
                    machine_id: target_machine_id.clone(),
                    kernel_id: target_kernel_id.clone(),
                    context_plan: Some(mismatched_plan),
                }),
        );
        let restarted_peer_harness = ManagedPeerRequestHarness {
            router: &restarted_router,
            state: &state,
        };
        let rebound = send_managed_peer_request(
            &restarted_peer_harness,
            source_kernel_id,
            &identity,
            &source_private_key,
            &target_public_key,
            RelayPeerRequest::FinalizeManagedContextImport {
                transfer_id: recovery_transfer_id.clone(),
                capability: RelayManagedContextCapability::new(recovery_capability.clone()),
            },
        )
        .await;
        assert!(
            matches!(
                &rebound,
                RelayPeerResponse::ManagedContextImportFailed {
                    code,
                    retryable: false,
                } if code == "managed_context_cloud_completion_rejected"
            ),
            "rebound finalize response: {rebound:?}"
        );
        assert!(!recovery_capability_root.exists());
        assert!(!recovery_vault_path.exists());
        assert!(!recovery_vault_envelope_path.exists());
        drop(restarted_router);
        drop(restarted_app);
        let recovery_reopened =
            crate::managed_context::transfer::ManagedContextTransferStore::open(
                root.join("kernel/managed-context-transfers"),
            )
            .expect("reopen recovered transfer store");
        let recovery_status = recovery_reopened
            .get_status(
                &recovery_transfer_id,
                &recovery_capability,
                &recovery_caller,
                crate::session::unix_epoch_ms(),
            )
            .expect("read rebound transfer failure after restart");
        assert_eq!(
            recovery_status.phase,
            crate::managed_context::transfer::ManagedContextTransferPhase::Failed
        );
        assert!(!recovery_capability_root.exists());
        assert!(!recovery_vault_path.exists());
        assert!(!recovery_vault_envelope_path.exists());
        lock_chariox_encrypted_vault(&source_vault_path).expect("lock source Vault");
        lock_chariox_encrypted_vault(&target_vault_path).expect("lock target Vault");
        fs::remove_dir_all(root).expect("remove managed peer fixture");
    }

    pub(super) struct ScopedEnv {
        name: &'static str,
        previous: Option<std::ffi::OsString>,
    }

    impl ScopedEnv {
        pub(super) fn set(name: &'static str, value: &std::ffi::OsStr) -> Self {
            let previous = std::env::var_os(name);
            std::env::set_var(name, value);
            Self { name, previous }
        }
    }

    impl Drop for ScopedEnv {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var(self.name, value),
                None => std::env::remove_var(self.name),
            }
        }
    }

    pub(super) struct ManagedPeerRequestHarness<'a> {
        pub(super) router: &'a Arc<CommandRouter>,
        pub(super) state: &'a Arc<RwLock<RelayClientState>>,
    }

    pub(super) async fn send_managed_peer_request(
        harness: &ManagedPeerRequestHarness<'_>,
        source_kernel_id: &str,
        identity: &RelayCallerIdentity,
        source_private_key: &str,
        target_public_key: &str,
        request: RelayPeerRequest,
    ) -> RelayPeerResponse {
        let encrypted_request = relay_crypto::encrypt_payload_for_peer(
            source_private_key,
            target_public_key,
            &serde_json::to_vec(&request).expect("serialize peer request"),
        )
        .expect("encrypt peer request");
        let outcome = handle_daemon_peer_request(
            harness.router,
            harness.state,
            source_kernel_id,
            Some(identity.clone()),
            encrypted_request,
        )
        .await;
        if let Some(error) = outcome.error {
            panic!("managed peer request failed: {error:?}");
        }
        let encrypted_response = outcome
            .encrypted_response
            .expect("managed peer encrypted response");
        let decrypted =
            relay_crypto::decrypt_payload_for_private_key(source_private_key, &encrypted_response)
                .expect("decrypt peer response");
        crate::transport::relay_peer::open_peer_plaintext(&decrypted.plaintext)
            .expect("decode peer response")
    }

    fn context_completion_fixture(
        transfer_state_path: std::path::PathBuf,
    ) -> (String, std::thread::JoinHandle<Vec<serde_json::Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind Cloud completion fixture");
        let address = listener.local_addr().expect("Cloud completion address");
        let fixture = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for attempt in 0..4 {
                let (mut stream, _) = listener.accept().expect("accept Cloud completion");
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .expect("Cloud completion read timeout");
                let mut request = Vec::new();
                let mut chunk = [0_u8; 4096];
                let (header_end, content_length) = loop {
                    let read = stream.read(&mut chunk).expect("read Cloud completion");
                    assert!(read > 0, "Cloud completion request ended before its body");
                    request.extend_from_slice(&chunk[..read]);
                    let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n")
                    else {
                        continue;
                    };
                    let headers = String::from_utf8_lossy(&request[..header_end]);
                    assert!(headers.starts_with("POST /v1/kernels/context/complete "));
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .expect("Cloud completion content length");
                    if request.len() < header_end + 4 + content_length {
                        continue;
                    }
                    break (header_end, content_length);
                };
                let body = serde_json::from_slice::<serde_json::Value>(
                    &request[header_end + 4..header_end + 4 + content_length],
                )
                .expect("decode Cloud completion request");
                if attempt == 2 {
                    let backup = transfer_state_path.with_extension("retirement-backup");
                    fs::rename(&transfer_state_path, &backup)
                        .expect("move transfer state before retirement failure");
                    fs::create_dir(&transfer_state_path)
                        .expect("block transfer state replacement during retirement");
                }
                let (status, response) = match attempt {
                    0 => (
                        "200 OK",
                        b"{\"ready\":true,\"observedState\":\"ready\"".to_vec(),
                    ),
                    1 => (
                        "200 OK",
                        serde_json::to_vec(&serde_json::json!({
                            "ready": true,
                            "observedState": "ready",
                            "contextManifestDigest": body["contextManifestDigest"],
                            "forwardCompatibleField": true,
                        }))
                        .expect("encode successful Cloud completion response"),
                    ),
                    _ => (
                        "409 Conflict",
                        serde_json::to_vec(&serde_json::json!({
                            "error": {
                                "message": "context completion conflicts with Cloud state",
                                "code": "identity_conflict",
                            },
                        }))
                        .expect("encode rejected Cloud completion response"),
                    ),
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    response.len()
                )
                .expect("write Cloud completion headers");
                stream
                    .write_all(&response)
                    .expect("write Cloud completion response");
                bodies.push(body);
            }
            bodies
        });
        (format!("http://{address}"), fixture)
    }

    fn test_cloud_profile(api_url: String, machine_id: String) -> PersistedCloudRelayProfile {
        PersistedCloudRelayProfile {
            kernel_id: None,
            kernel_credential: None,
            kernel_public_key_thumbprint: None,
            api_url,
            email: "user@example.test".to_string(),
            account_id: "account-1".to_string(),
            user_id: "user-1".to_string(),
            account_slug: "account".to_string(),
            realm_id: "realm-1".to_string(),
            relay_url: "wss://relay.example.test".to_string(),
            issuer_id: "issuer-1".to_string(),
            client_id: None,
            client_alias: None,
            machine_id: Some(machine_id),
            machine_credential: Some(test_machine_credential()),
            cloud_session_token: None,
            cloud_session_expires_at_ms: None,
            kernel_unlinked: false,
            kernel_removal_pending: false,
            token_expires_at_ms: None,
            direct_lease_public_key: None,
        }
    }

    fn test_machine_credential() -> String {
        format!("mcred_{}", "m".repeat(43))
    }

    fn git(path: &std::path::Path, args: &[&str]) {
        let output = crate::process_spawn::command("git")
            .args(args)
            .current_dir(path)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
#[path = "owner_context_drill.rs"]
mod owner_context_drill;

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
#[path = "retained_projects_tests.rs"]
mod retained_projects_tests;

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod peer_agent_stamp_tests {
    use super::*;
    use crate::transport::relay_peer::{
        PeerAgentAddress, PeerAgentStamp, PeerCallerAuthority, PEER_AGENT_PROTOCOL_VERSION,
    };

    fn message_from(kernel: &str) -> RelayPeerRequest {
        RelayPeerRequest::PeerAgentMessage {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            request_id: "request-1".into(),
            sender: PeerAgentStamp {
                kernel_id: kernel.into(),
                room_id: "room".into(),
                agent_id: "agent".into(),
            },
            target: PeerAgentAddress {
                room: "room-b".into(),
                agent: "peer".into(),
            },
            message: "hello".into(),
            urgent: false,
            reply_requested: false,
            caller_authority: PeerCallerAuthority {
                mode: crate::provider::AgentExecutionMode::Build,
                permission_level: crate::provider::AgentPermissionLevel::Required,
            },
        }
    }

    #[test]
    fn an_app_stamp_naming_another_kernel_is_refused() {
        let from = |kernel: &str| RelayPeerRequest::PeerAppMessage {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            request_id: "request-1".into(),
            sender: crate::transport::relay_peer::PeerAppStamp {
                kernel_id: kernel.into(),
                installation_id: "app-1".into(),
                app_id: "com.chariox.todo".into(),
                app_display_name: "Todo".into(),
            },
            target: PeerAgentAddress {
                room: "room-b".into(),
                agent: "peer".into(),
            },
            message: "Todo due now".into(),
        };
        assert!(peer_agent_request(&from("kernel-a")));
        assert!(peer_agent_stamp_matches(&from("kernel-a"), "kernel-a"));
        assert!(!peer_agent_stamp_matches(&from("kernel-c"), "kernel-a"));
    }

    #[test]
    fn a_peer_agent_stamp_naming_another_kernel_is_refused() {
        assert!(peer_agent_request(&message_from("kernel-a")));
        assert!(peer_agent_stamp_matches(
            &message_from("kernel-a"),
            "kernel-a"
        ));
        assert!(peer_agent_stamp_matches(
            &message_from("kernel-a"),
            "kernel-a:peer-tmp:daemon-peer-tmp-1"
        ));
        assert!(!peer_agent_stamp_matches(
            &message_from("kernel-c"),
            "kernel-a"
        ));
    }
}
