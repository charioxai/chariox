use std::time::{SystemTime, UNIX_EPOCH};

use rand::RngCore;

use crate::error::DaemonError;
use crate::local::{
    CreatePairingInviteRequest, CreateTerminalPairingLinkRequest, JoinPairingInviteRequest,
    JoinTerminalPairingLinkRequest, LocalDaemonRequest, LocalDaemonResponse, PairingInviteIntent,
    PairingInviteRecord, PairingJoinRecord, TerminalPairingLinkRecord, TerminalType,
};
use crate::runtime::cloud_api_client::{
    issue_cloud_terminal_client_token, CloudTerminalClientOptions,
};
use crate::runtime::cloud_relay_connection_executor::require_cloud_relay_token_key_binding;
use crate::runtime::invite_tokens::{
    decode_pairing_invite_token, encode_pairing_invite_token, encode_terminal_pairing_link,
    PairingInviteToken,
};
use crate::runtime::projection::{DaemonConfigProjectionStore, ProviderCatalogProjectionStore};
use crate::runtime::state::KernelRuntimeState;
use crate::runtime::terminal_pairings::{
    execute_list_paired_clients_request, execute_list_terminals_request,
    execute_record_paired_client_request, execute_revoke_paired_client_request,
    public_key_thumbprint, terminal_record, terminal_type_from_str,
};
use crate::session::unix_epoch_ms;

pub(crate) async fn execute_pairing_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    approved_by: Option<String>,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    match request {
        LocalDaemonRequest::CreatePairingInvite(request) => {
            execute_create_pairing_invite_request(config_projection, request).await
        }
        LocalDaemonRequest::JoinPairingInvite(request) => {
            execute_join_pairing_invite_request(
                runtime_state,
                config_projection,
                provider_catalog_projection,
                approved_by,
                request,
            )
            .await
        }
        LocalDaemonRequest::CreateTerminalPairingLink(request) => {
            execute_create_terminal_pairing_link_request(
                runtime_state,
                config_projection,
                approved_by,
                request,
            )
            .await
        }
        LocalDaemonRequest::JoinTerminalPairingLink(request) => {
            let key_thumbprint = request.public_key_thumbprint.clone();
            let joined = execute_join_terminal_pairing_link_request(
                runtime_state,
                config_projection,
                approved_by,
                request,
            )
            .await?;
            // A key the owner revoked as a gateway is paired again by a link they just made.
            if let (Some(thumbprint), LocalDaemonResponse::TerminalPairingLinkJoined { .. }) =
                (key_thumbprint, &joined)
            {
                let path = super::kernel_gateway::origins::path_in(
                    &config_projection.snapshot().private_runtime_state_root(),
                );
                super::kernel_gateway::origins::reinstate(&path, &thumbprint)?;
            }
            Ok(joined)
        }
        LocalDaemonRequest::ListTerminals(_)
            if super::self_host_terminal_grants::required(&config_projection.snapshot()) =>
        {
            Ok(LocalDaemonResponse::TerminalsListed {
                terminals: super::self_host_terminal_grants::entries(
                    &config_projection.snapshot(),
                )?
                .into_iter()
                .map(terminal_record)
                .collect(),
            })
        }
        LocalDaemonRequest::ListTerminals(_) => execute_list_terminals_request(),
        LocalDaemonRequest::ListPairedClients(_)
            if super::self_host_terminal_grants::required(&config_projection.snapshot()) =>
        {
            let mut clients: Vec<_> =
                super::self_host_terminal_grants::entries(&config_projection.snapshot())?
                    .into_iter()
                    .map(super::terminal_pairings::paired_client_record)
                    .collect();
            clients.extend(gateway_clients(config_projection)?);
            Ok(LocalDaemonResponse::PairedClientsListed { clients })
        }
        LocalDaemonRequest::ListPairedClients(_) => {
            let LocalDaemonResponse::PairedClientsListed { mut clients } =
                execute_list_paired_clients_request()?
            else {
                unreachable!("listing paired clients answers PairedClientsListed")
            };
            clients.extend(gateway_clients(config_projection)?);
            Ok(LocalDaemonResponse::PairedClientsListed { clients })
        }
        LocalDaemonRequest::RevokePairedClient(request)
            if request
                .client_id
                .starts_with(super::kernel_gateway::origins::CLIENT_PREFIX) =>
        {
            let path = super::kernel_gateway::origins::path_in(
                &config_projection.snapshot().private_runtime_state_root(),
            );
            let revoked = super::kernel_gateway::origins::revoke(&path, &request.client_id)?
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "revoke paired client",
                    message: format!("no gateway {} reached this machine", request.client_id),
                })?;
            Ok(LocalDaemonResponse::PairedClientRevoked {
                client: gateway_client_record(revoked),
            })
        }
        // The owner lets a revoked gateway back in: the same list that revoked it records it again.
        LocalDaemonRequest::RecordPairedClient(request)
            if request
                .client_id
                .starts_with(super::kernel_gateway::origins::CLIENT_PREFIX) =>
        {
            let thumbprint =
                &request.client_id[super::kernel_gateway::origins::CLIENT_PREFIX.len()..];
            let path = super::kernel_gateway::origins::path_in(
                &config_projection.snapshot().private_runtime_state_root(),
            );
            let origin =
                super::kernel_gateway::origins::reinstate(&path, thumbprint)?.ok_or_else(|| {
                    DaemonError::LocalTransport {
                        operation: "record paired client",
                        message: format!("no revoked gateway {} to pair again", request.client_id),
                    }
                })?;
            Ok(LocalDaemonResponse::PairedClientRecorded {
                client: gateway_client_record(origin),
            })
        }
        LocalDaemonRequest::RecordPairedClient(request)
            if super::self_host_terminal_grants::required(&config_projection.snapshot()) =>
        {
            let paired_at_ms = request.paired_at_ms.unwrap_or_else(unix_epoch_ms);
            let client = super::self_host_terminal_grants::record(
                &config_projection.snapshot(),
                crate::config::PersistedClientPairing {
                    client_id: request.client_id.clone(),
                    public_key_thumbprint: request.public_key_thumbprint.clone(),
                    alias: request.alias.clone(),
                    paired_at_ms,
                    terminal_type: request
                        .terminal_type
                        .unwrap_or(TerminalType::Cli)
                        .as_str()
                        .to_string(),
                    revoked: false,
                    approved_by: approved_by.clone(),
                },
            )?;
            let _ = execute_record_paired_client_request(request, approved_by, unix_epoch_ms)?;
            Ok(LocalDaemonResponse::PairedClientRecorded {
                client: super::terminal_pairings::paired_client_record(client),
            })
        }
        LocalDaemonRequest::RecordPairedClient(request) => {
            execute_record_paired_client_request(request, approved_by, unix_epoch_ms)
        }
        LocalDaemonRequest::RevokePairedClient(request)
            if super::self_host_terminal_grants::required(&config_projection.snapshot()) =>
        {
            let revoked = super::self_host_terminal_grants::revoke(
                &config_projection.snapshot(),
                &request.client_id,
            )?;
            let _ = crate::config::DaemonConfig::revoke_paired_client(&request.client_id);
            Ok(LocalDaemonResponse::PairedClientRevoked {
                client: super::terminal_pairings::paired_client_record(revoked),
            })
        }
        LocalDaemonRequest::RevokePairedClient(request) => {
            execute_revoke_paired_client_request(request)
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "pairing request",
            message: "unsupported pairing request".to_string(),
        }),
    }
}

fn gateway_client_record(
    origin: super::kernel_gateway::origins::GatewayOrigin,
) -> crate::local::PairedClientRecord {
    crate::local::PairedClientRecord {
        client_id: origin.client_id(),
        alias: Some(format!("Agent gateway of {}", origin.listed_name())),
        terminal_type: Some(TerminalType::Cli),
        public_key_thumbprint: origin.key_thumbprint,
        paired_at_ms: origin.first_seen_ms,
        revoked: origin.revoked,
        approved_by: None,
    }
}

/// The other kernels' gateways that reached this kernel, listed beside its paired clients.
fn gateway_clients(
    config_projection: &DaemonConfigProjectionStore,
) -> Result<Vec<crate::local::PairedClientRecord>, DaemonError> {
    let path = super::kernel_gateway::origins::path_in(
        &config_projection.snapshot().private_runtime_state_root(),
    );
    Ok(super::kernel_gateway::origins::entries(&path)?
        .into_iter()
        .map(gateway_client_record)
        .collect())
}

pub(crate) async fn execute_create_pairing_invite_request(
    config_projection: &DaemonConfigProjectionStore,
    request: CreatePairingInviteRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let config = config_projection.snapshot();
    let relay_url = config
        .relay_url
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "create pairing invite",
            message: "relay URL must be configured before creating an invite".to_string(),
        })?;
    let relay_token = config
        .relay_token
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "create pairing invite",
            message: "relay token must be configured before creating an invite".to_string(),
        })?;
    if (crate::runtime::cloud_relay_control::cloud_relay_transport_selected(&config)
        && config
            .cloud_relay
            .as_ref()
            .is_some_and(|profile| profile.kernel_credential.is_some()))
        || super::self_host_terminal_grants::pairing_transport_token(relay_token.clone())
            != relay_token
    {
        return Err(DaemonError::LocalTransport {
            operation: "create pairing invite",
            message: "scoped kernel credentials cannot be exported in an invite; use an operator-issued transport credential and a terminal pairing link".into(),
        });
    }
    if request.intent == PairingInviteIntent::Client
        && super::self_host_terminal_grants::required(&config)
        && super::relay_issuer::enabled(&config)?
    {
        return Err(DaemonError::LocalTransport {
            operation: "create pairing invite",
            message: "this kernel issues its own client relay tokens; pair the client with a terminal pairing link".into(),
        });
    }
    let issued_at_ms = current_unix_ms();
    let expires_at_ms =
        issued_at_ms.saturating_add(request.expires_in_ms.unwrap_or(15 * 60 * 1000));
    let invite_id = random_hex_id();
    let token = PairingInviteToken {
        version: 1,
        intent: request.intent,
        invite_id: invite_id.clone(),
        relay_url: relay_url.clone(),
        relay_token,
        target_daemon_id: config.daemon_id.clone(),
        target_daemon_alias: config.machine_name(),
        issuer_machine_id: config.host_machine_id.clone(),
        issued_at_ms,
        expires_at_ms,
        terminal_type: request
            .terminal_type
            .map(|terminal_type| terminal_type.as_str().to_string()),
        pairing_code: request.terminal_type.map(|_| random_pairing_code()),
        terminal_id: None,
    };
    let invite_token = encode_pairing_invite_token(&token)?;
    Ok(LocalDaemonResponse::PairingInviteCreated {
        invite: PairingInviteRecord {
            intent: token.intent,
            invite_id,
            invite_token,
            relay_url,
            target_daemon_id: token.target_daemon_id,
            target_daemon_alias: token.target_daemon_alias,
            issued_at_ms,
            expires_at_ms,
        },
    })
}

pub(crate) async fn execute_create_terminal_pairing_link_request(
    _runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    approved_by: Option<String>,
    request: CreateTerminalPairingLinkRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let config = config_projection.snapshot();
    if crate::runtime::cloud_relay_control::cloud_relay_transport_selected(&config)
        && !matches!(request.terminal_type, Some(TerminalType::Cli))
    {
        return Err(DaemonError::LocalTransport {
            operation: "create terminal pairing link",
            message: "This machine is in Chariox Cloud and needs no pairing link. Open Chariox in the other browser and sign in with the same account."
                .to_string(),
        });
    }
    let terminal_type = request.terminal_type.unwrap_or(TerminalType::Cli);
    let relay_url = config
        .relay_url
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "create terminal pairing link",
            message: "relay URL must be configured before creating a terminal pairing link"
                .to_string(),
        })?;
    let issued_at_ms = current_unix_ms();
    let mut expires_at_ms =
        issued_at_ms.saturating_add(request.expires_in_ms.unwrap_or(15 * 60 * 1000));
    let invite_id = random_hex_id();
    let pairing_code = random_pairing_code();
    let mut terminal_id = format!("{}-{}", terminal_type.as_str(), random_hex_id());
    let target_daemon_id = config.daemon_id.clone();
    let target_daemon_alias = config.machine_name();
    // Enrollment can issue a CLIENT grant only after the receiving terminal
    // supplies its key. Bootstrap belongs to that terminal's own client profile.
    let relay_token = if config.cloud_relay.as_ref().is_some_and(|profile| {
        crate::runtime::cloud_relay_control::cloud_relay_transport_selected(&config)
            && profile.kernel_credential.is_some()
    }) {
        "cloud-client-token-required".into()
    } else if let Some(profile) = config.cloud_relay.clone().filter(|profile| {
        crate::runtime::cloud_relay_control::cloud_relay_transport_selected(&config)
            && (profile.cloud_session_token.is_some() || profile.machine_credential.is_some())
    }) {
        // A refused receiving terminal grant does not revoke the issuer.
        let (qualified_id, issued) = issue_cloud_terminal_client_token(
            &profile,
            &terminal_id,
            &target_daemon_id,
            CloudTerminalClientOptions {
                pair_account_client: true,
                client_alias: Some(format!("{} terminal", terminal_type.as_str())),
                ..CloudTerminalClientOptions::default()
            },
        )
        .await?;
        terminal_id = qualified_id;
        issued.token
    } else {
        super::self_host_terminal_grants::pairing_transport_token(
            config
                .relay_token
                .clone()
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "create terminal pairing link",
                    message:
                        "relay token must be configured before creating a terminal pairing link"
                            .to_string(),
                })?,
        )
    };
    let relay_token = if super::self_host_terminal_grants::required(&config) {
        // With the kernel issuer on, the link carries a pairing-only client
        // token, never the operator's registration token.
        match super::relay_issuer::pairing_link_token(&config, &terminal_id, expires_at_ms)? {
            Some(token) => {
                // Advertise only the lifetime the relay will actually admit,
                // including the token cap and JWT whole-second precision.
                expires_at_ms = token.expires_at_ms;
                token.relay_token
            }
            None => super::self_host_terminal_grants::pairing_transport_token(relay_token),
        }
    } else {
        relay_token
    };
    let token = PairingInviteToken {
        version: 1,
        intent: PairingInviteIntent::Client,
        invite_id: invite_id.clone(),
        relay_url: relay_url.clone(),
        relay_token,
        target_daemon_id,
        target_daemon_alias,
        issuer_machine_id: config.host_machine_id.clone(),
        issued_at_ms,
        expires_at_ms,
        terminal_type: Some(terminal_type.as_str().to_string()),
        pairing_code: Some(pairing_code.clone()),
        terminal_id: Some(terminal_id.clone()),
    };
    let pairing_link = encode_terminal_pairing_link(&token)?;
    if super::self_host_terminal_grants::required(&config) {
        super::self_host_terminal_grants::register(
            &config,
            &pairing_link,
            &terminal_id,
            expires_at_ms,
            terminal_type.as_str(),
            token.target_daemon_alias.clone(),
            approved_by,
        )?;
    } else {
        let _ = crate::config::DaemonConfig::record_paired_terminal_with_origin(
            terminal_id.clone(),
            format!("pairing-link:{invite_id}"),
            token.target_daemon_alias.clone(),
            issued_at_ms,
            terminal_type.as_str(),
            approved_by,
        )?;
    }
    Ok(LocalDaemonResponse::TerminalPairingLinkCreated {
        pairing: TerminalPairingLinkRecord {
            terminal_id,
            pairing_link,
            pairing_code,
            invite_id,
            relay_url,
            target_daemon_id: token.target_daemon_id,
            target_daemon_alias: token.target_daemon_alias,
            terminal_type,
            issued_at_ms,
            expires_at_ms,
        },
    })
}

pub(crate) async fn execute_join_pairing_invite_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    approved_by: Option<String>,
    request: JoinPairingInviteRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let token = decode_pairing_invite_token(&request.invite_token)?;
    let now_ms = current_unix_ms();
    if token.expires_at_ms <= now_ms {
        return Err(DaemonError::LocalTransport {
            operation: "join pairing invite",
            message: "pairing invite is expired".to_string(),
        });
    }
    let config = config_projection.snapshot();
    let subject_id = request.subject_id.unwrap_or_else(|| match token.intent {
        PairingInviteIntent::Client => token
            .terminal_id
            .clone()
            .unwrap_or_else(|| format!("client-{}", random_hex_id())),
        PairingInviteIntent::Machine => config.host_machine_id.clone(),
    });
    let public_key_thumbprint = request
        .public_key_thumbprint
        .unwrap_or_else(|| public_key_thumbprint(&config.relay_public_key));
    match token.intent {
        PairingInviteIntent::Client => {
            crate::config::DaemonConfig::record_paired_terminal_with_origin(
                subject_id.clone(),
                public_key_thumbprint.clone(),
                request.alias.clone(),
                now_ms,
                token.terminal_type.as_deref().unwrap_or("cli"),
                approved_by,
            )?;
        }
        PairingInviteIntent::Machine => {
            crate::config::DaemonConfig::pair_remote_machine(
                subject_id.clone(),
                public_key_thumbprint.clone(),
                now_ms,
            )?;
            runtime_state
                .configure_relay(Some(token.relay_url.clone()), Some(token.relay_token), true)
                .await?;
            provider_catalog_projection.invalidate();
        }
    }
    Ok(LocalDaemonResponse::PairingInviteJoined {
        pairing: PairingJoinRecord {
            intent: token.intent,
            subject_id,
            relay_url: token.relay_url,
            target_daemon_id: token.target_daemon_id,
            alias: request.alias,
            public_key_thumbprint,
            paired_at_ms: now_ms,
        },
    })
}

pub(crate) async fn execute_join_terminal_pairing_link_request(
    _runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    approved_by: Option<String>,
    request: JoinTerminalPairingLinkRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let token = decode_pairing_invite_token(&request.pairing_link)?;
    let now_ms = current_unix_ms();
    if token.expires_at_ms <= now_ms {
        return Err(DaemonError::LocalTransport {
            operation: "join terminal pairing link",
            message: "terminal pairing link is expired".to_string(),
        });
    }
    if token.intent != PairingInviteIntent::Client {
        return Err(DaemonError::LocalTransport {
            operation: "join terminal pairing link",
            message: "pairing link is not for a terminal".to_string(),
        });
    }
    let config = config_projection.snapshot();
    if crate::runtime::cloud_relay_control::cloud_relay_transport_selected(&config)
        && config
            .cloud_relay
            .as_ref()
            .is_some_and(|profile| profile.kernel_credential.is_some())
        && (token.target_daemon_id != config.daemon_id
            || config.relay_url.as_deref() != Some(token.relay_url.as_str())
            || request.public_key_thumbprint.is_none())
    {
        return Err(DaemonError::LocalTransport {
            operation: "join terminal pairing link",
            message:
                "enrolled terminal pairing requires the receiving key and this exact kernel/relay"
                    .into(),
        });
    }
    let terminal_type = request
        .terminal_type
        .or_else(|| token.terminal_type.as_deref().map(terminal_type_from_str))
        .unwrap_or(TerminalType::Cli);
    let mut terminal_id = request
        .terminal_id
        .or(token.terminal_id.clone())
        .unwrap_or_else(|| format!("{}-{}", terminal_type.as_str(), random_hex_id()));
    let joined_thumbprint = request
        .public_key_thumbprint
        .clone()
        .unwrap_or_else(|| public_key_thumbprint(&config.relay_public_key));
    if super::self_host_terminal_grants::required(&config) {
        if token.target_daemon_id != config.daemon_id
            || config.relay_url.as_deref() != Some(token.relay_url.as_str())
        {
            return Err(DaemonError::LocalTransport {
                operation: "join terminal pairing link",
                message: "pairing link targets another kernel or relay".into(),
            });
        }
        if joined_thumbprint.len() != 64
            || !joined_thumbprint
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(DaemonError::LocalTransport {
                operation: "join terminal pairing link",
                message: "terminal pairing requires a SHA-256 key thumbprint".into(),
            });
        }
        let grant = super::self_host_terminal_grants::redeem(
            &config,
            &request.pairing_link,
            crate::config::PersistedClientPairing {
                client_id: terminal_id.clone(),
                public_key_thumbprint: joined_thumbprint.clone(),
                alias: request.alias.clone(),
                paired_at_ms: now_ms,
                terminal_type: terminal_type.as_str().into(),
                revoked: false,
                approved_by,
            },
        )?;
        let relay_token = match request.public_key_thumbprint {
            Some(_) => super::relay_issuer::paired_terminal_token(&config, &grant)?,
            None => None,
        };
        return Ok(LocalDaemonResponse::TerminalPairingLinkJoined {
            terminal: terminal_record(grant),
            pairing: PairingJoinRecord {
                intent: PairingInviteIntent::Client,
                subject_id: terminal_id,
                relay_url: token.relay_url,
                target_daemon_id: token.target_daemon_id,
                alias: request.alias,
                public_key_thumbprint: joined_thumbprint,
                paired_at_ms: now_ms,
            },
            relay_token,
            kernel_pairing: request.public_key_thumbprint.is_some(),
        });
    }
    let pending_approved_by = token.terminal_id.as_deref().and_then(|pending_id| {
        crate::config::DaemonConfig::client_pairing_entries()
            .into_iter()
            .find(|entry| entry.client_id == pending_id)
            .and_then(|entry| entry.approved_by)
    });
    let relay_token = if request.public_key_thumbprint.is_some() {
        if joined_thumbprint.len() != 64
            || !joined_thumbprint
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(DaemonError::LocalTransport {
                operation: "join terminal pairing link",
                message: "CLI public key thumbprint must be a lowercase SHA-256 hex value"
                    .to_string(),
            });
        }
        let profile = config
            .cloud_relay
            .clone()
            .filter(|profile| {
                profile.relay_url == token.relay_url
                    && (profile.kernel_credential.is_some()
                        || profile.cloud_session_token.is_some()
                        || profile.machine_credential.is_some())
            })
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "join terminal pairing link",
                message: "key-bound terminal pairing requires active Cloud relay credentials for the target relay".to_string(),
            })?;
        let issued = match issue_cloud_terminal_client_token(
            &profile,
            &terminal_id,
            &token.target_daemon_id,
            CloudTerminalClientOptions {
                public_key_thumbprint: Some(joined_thumbprint.clone()),
                ..CloudTerminalClientOptions::default()
            },
        )
        .await
        {
            Ok((qualified_id, issued)) => {
                terminal_id = qualified_id;
                issued
            }
            Err(error) => {
                // A refused receiving terminal grant does not revoke the issuer.
                return Err(error);
            }
        };
        require_cloud_relay_token_key_binding(&issued.token, &joined_thumbprint)?;
        Some(issued.token)
    } else {
        None
    };
    let client = crate::config::DaemonConfig::record_paired_terminal_with_origin(
        terminal_id.clone(),
        joined_thumbprint.clone(),
        request.alias.clone(),
        now_ms,
        terminal_type.as_str(),
        approved_by.or(pending_approved_by),
    )?;
    let terminal = terminal_record(client);
    Ok(LocalDaemonResponse::TerminalPairingLinkJoined {
        terminal,
        pairing: PairingJoinRecord {
            intent: PairingInviteIntent::Client,
            subject_id: terminal_id,
            relay_url: token.relay_url,
            target_daemon_id: token.target_daemon_id,
            alias: request.alias,
            public_key_thumbprint: joined_thumbprint,
            paired_at_ms: now_ms,
        },
        relay_token,
        kernel_pairing: false,
    })
}

fn random_hex_id() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn random_pairing_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut bytes);
    let value: String = bytes
        .iter()
        .map(|byte| ALPHABET[(*byte as usize) % ALPHABET.len()] as char)
        .collect();
    format!("{}-{}", &value[..4], &value[4..])
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod self_host_invite_tests {
    use super::*;

    #[tokio::test]
    async fn private_relay_with_retained_cloud_profile_requires_terminal_grants() {
        // MP-08 / MP-10 / MP-11: enrollment cannot bypass private-relay admission.
        use crate::runtime::self_host_terminal_grants as grants;
        use std::sync::Arc;
        let root = std::env::temp_dir().join(format!(
            "chariox-loginux-review-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path = Some(root.join("state.db").display().to_string());
        config.relay_url = Some("ws://operator-relay".into());
        config.relay_token = Some("synthetic-operator-transport".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            relay_url: "wss://cloud-relay".into(),
            kernel_credential: Some("synthetic-enrollment".into()),
            ..Default::default()
        });
        assert!(grants::admit(&config, "unpaired-terminal-key", None).is_err());
        let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        let projection = app.config_projection_store();
        let catalog = app.provider_catalog_projection_store();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        );
        let runtime = router.runtime_state();
        let created = execute_create_terminal_pairing_link_request(
            &runtime,
            &projection,
            None,
            serde_json::from_value(serde_json::json!({})).unwrap(),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::TerminalPairingLinkCreated { pairing } = created else {
            panic!("expected terminal pairing link");
        };
        assert_eq!(grants::entries(&config).unwrap().len(), 1);
        let join = JoinTerminalPairingLinkRequest {
            pairing_link: pairing.pairing_link.clone(),
            terminal_id: Some(pairing.terminal_id.clone()),
            public_key_thumbprint: Some(public_key_thumbprint("terminal-key")),
            alias: None,
            terminal_type: Some(TerminalType::Cli),
        };
        let mut other = config.clone();
        other.daemon_id = "other-kernel".into();
        assert!(execute_join_terminal_pairing_link_request(
            &runtime,
            &DaemonConfigProjectionStore::new(other),
            None,
            join.clone(),
        )
        .await
        .is_err());
        let joined = execute_join_terminal_pairing_link_request(&runtime, &projection, None, join)
            .await
            .unwrap();
        assert!(matches!(
            joined,
            LocalDaemonResponse::TerminalPairingLinkJoined {
                relay_token: None,
                kernel_pairing: true,
                ..
            }
        ));
        assert!(grants::admit(&config, "terminal-key", None)
            .unwrap()
            .is_some());
        for request in [
            LocalDaemonRequest::ListTerminals(crate::local::ListTerminalsRequest),
            LocalDaemonRequest::ListPairedClients(crate::local::ListPairedClientsRequest),
        ] {
            let response = execute_pairing_request(&runtime, &projection, &catalog, None, request)
                .await
                .unwrap();
            match response {
                LocalDaemonResponse::TerminalsListed { terminals } => {
                    assert_eq!(terminals.len(), 1)
                }
                LocalDaemonResponse::PairedClientsListed { clients } => {
                    assert_eq!(clients.len(), 1)
                }
                _ => panic!("expected paired terminal inventory"),
            }
        }
        execute_pairing_request(
            &runtime,
            &projection,
            &catalog,
            None,
            LocalDaemonRequest::RevokePairedClient(
                serde_json::from_value(serde_json::json!({ "client_id": pairing.terminal_id }))
                    .unwrap(),
            ),
        )
        .await
        .unwrap();
        assert!(grants::admit(&config, "terminal-key", None).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn cloud_generic_invites_cannot_export_kernel_transport_tokens() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some("wss://cloud-relay".into());
        config.relay_token = Some("chariox-scoped-v1.synthetic.signature".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            kernel_credential: Some("synthetic-kernel-credential".into()),
            relay_url: "wss://cloud-relay".into(),
            ..Default::default()
        });
        let projection = DaemonConfigProjectionStore::new(config);
        for intent in [PairingInviteIntent::Client, PairingInviteIntent::Machine] {
            let request = serde_json::from_value(serde_json::json!({"intent": intent})).unwrap();
            assert!(execute_create_pairing_invite_request(&projection, request)
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn generic_invites_cannot_export_a_scoped_kernel_transport_credential() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some("ws://operator-relay".into());
        config.relay_token = Some("chariox-scoped-v1.synthetic.signature".into());
        let projection = DaemonConfigProjectionStore::new(config);
        for intent in [PairingInviteIntent::Client, PairingInviteIntent::Machine] {
            let request: CreatePairingInviteRequest =
                serde_json::from_value(serde_json::json!({"intent": intent})).unwrap();
            let result = execute_create_pairing_invite_request(&projection, request).await;
            assert!(result.is_err());
        }
    }

    #[tokio::test]
    async fn issuer_on_links_carry_a_kernel_token_and_joins_return_a_key_bound_one() {
        use chariox_relay::auth::{
            KernelIssuerKeys, RelayAction, RelayAuthRequest, RelayAuthVerifier, SelfHostedVerifier,
        };
        let root = std::env::temp_dir().join(format!(
            "chariox-pairing-issuer-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path = Some(root.join("state.db").display().to_string());
        config.relay_url = Some("ws://operator-relay".into());
        config.relay_token = Some("operator-test-token".into());
        config.cloud_relay = None;
        let projection = DaemonConfigProjectionStore::new(config.clone());
        let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            1,
        );
        let runtime = router.runtime_state();
        let caller = crate::runtime::command::KernelCaller::for_source(
            &crate::runtime::command::KernelCommandSource::LocalIpc,
        );
        let LocalDaemonResponse::RelayIssuer {
            issuer: Some(issuer),
        } = super::super::relay_issuer::execute_relay_issuer_request(
            &config,
            &caller,
            LocalDaemonRequest::ConfigureRelayIssuer(crate::local::ConfigureRelayIssuerRequest {
                step: crate::local::RelayIssuerStep::Enable,
            }),
        )
        .unwrap()
        else {
            panic!("issuer enable")
        };
        let relay = RelayAuthVerifier::self_hosted(
            "operator-test-token".into(),
            KernelIssuerKeys::parse(&issuer.relay_issuer_keys).unwrap(),
        );
        let LocalDaemonResponse::TerminalPairingLinkCreated { pairing } =
            execute_create_terminal_pairing_link_request(
                &runtime,
                &projection,
                None,
                CreateTerminalPairingLinkRequest {
                    terminal_type: None,
                    alias: None,
                    expires_in_ms: Some(2 * 60 * 60 * 1000),
                },
            )
            .await
            .unwrap()
        else {
            panic!("link")
        };
        let link = decode_pairing_invite_token(&pairing.pairing_link).unwrap();
        assert_ne!(link.relay_token, "operator-test-token");
        let admitted = relay
            .verify(RelayAuthRequest {
                token: &link.relay_token,
                action: RelayAction::ClientConnect,
                target: Some(&config.daemon_id),
            })
            .unwrap();
        assert_eq!(admitted.public_key_thumbprint, None);
        // The link, pending registration and UI must agree with relay admission,
        // including the JWT's whole-second expiry and maximum token lifetime.
        assert_eq!(pairing.expires_at_ms, admitted.expires_at_ms);
        assert_eq!(link.expires_at_ms, admitted.expires_at_ms);
        assert!(pairing.expires_at_ms <= current_unix_ms() + 60 * 60 * 1000);
        let pending: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                config
                    .private_runtime_state_root()
                    .join("terminal-grants.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            pending["pending"][0]["expires_at_ms"],
            pairing.expires_at_ms
        );
        for (now_ms, accepted) in [
            (pairing.expires_at_ms - 1, true),
            (pairing.expires_at_ms, false),
        ] {
            let verifier = SelfHostedVerifier::new(
                "operator-test-token".into(),
                KernelIssuerKeys::parse(&issuer.relay_issuer_keys).unwrap(),
                Some(now_ms),
            );
            assert_eq!(
                verifier
                    .verify(RelayAuthRequest {
                        token: &link.relay_token,
                        action: RelayAction::ClientConnect,
                        target: Some(&config.daemon_id),
                    })
                    .is_ok(),
                accepted
            );
        }
        let thumbprint = public_key_thumbprint("terminal-key");
        let LocalDaemonResponse::TerminalPairingLinkJoined { relay_token, .. } =
            execute_join_terminal_pairing_link_request(
                &runtime,
                &projection,
                None,
                JoinTerminalPairingLinkRequest {
                    pairing_link: pairing.pairing_link.clone(),
                    terminal_id: None,
                    terminal_type: None,
                    alias: None,
                    public_key_thumbprint: Some(thumbprint.clone()),
                },
            )
            .await
            .unwrap()
        else {
            panic!("join")
        };
        let bound = relay
            .verify(RelayAuthRequest {
                token: relay_token.as_deref().expect("key-bound token"),
                action: RelayAction::PacketRoute,
                target: Some(&config.daemon_id),
            })
            .unwrap();
        assert_eq!(bound.public_key_thumbprint, Some(thumbprint));
        assert_eq!(bound.client_id, Some(pairing.terminal_id));
    }

    #[tokio::test]
    async fn row_2960_cloud_refuses_browser_and_omitted_pairing_link_and_keeps_explicit_cli_and_self_hosted(
    ) {
        crate::test_support::isolated_env_test!();
        let expected_refusal = "This machine is in Chariox Cloud and needs no pairing link. Open Chariox in the other browser and sign in with the same account.";
        let root = crate::test_support::TestWorktree::new("row-2960-cloud-pairing-refusal");
        std::env::set_var("CHARIOX_HOME", root.path().join("home"));

        let mut cloud_config = crate::config::DaemonConfig::for_tests();
        cloud_config.user_config.state.path =
            Some(root.path().join("cloud-state.db").display().to_string());
        cloud_config.relay_url = Some("wss://cloud-relay.example.test".into());
        cloud_config.relay_token = Some("synthetic-cloud-relay-token".into());
        cloud_config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            relay_url: "wss://cloud-relay.example.test".into(),
            kernel_credential: Some("synthetic-kernel-credential".into()),
            ..Default::default()
        });
        let cloud_app = crate::app::DaemonApp::bootstrap(cloud_config).unwrap();
        let cloud_projection = cloud_app.config_projection_store();
        let cloud_router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            std::sync::Arc::new(tokio::sync::Mutex::new(cloud_app)),
            1,
        );
        let cloud_runtime = cloud_router.runtime_state();

        for terminal_type in [None, Some(TerminalType::Web)] {
            let err = execute_create_terminal_pairing_link_request(
                &cloud_runtime,
                &cloud_projection,
                None,
                CreateTerminalPairingLinkRequest {
                    terminal_type,
                    alias: None,
                    expires_in_ms: None,
                },
            )
            .await
            .expect_err("Cloud machine must refuse browser and untyped pairing links");
            assert!(
                err.to_string().contains(expected_refusal),
                "unexpected refusal for {terminal_type:?}: {err}"
            );
        }
        assert!(
            crate::config::DaemonConfig::client_pairing_entries().is_empty(),
            "refused Cloud pairing link must not record a paired terminal"
        );

        let cli_created = execute_create_terminal_pairing_link_request(
            &cloud_runtime,
            &cloud_projection,
            None,
            CreateTerminalPairingLinkRequest {
                terminal_type: Some(TerminalType::Cli),
                alias: Some("cloud-cli".into()),
                expires_in_ms: None,
            },
        )
        .await
        .expect("explicit CLI pairing link on Cloud must stay working");
        assert!(matches!(
            cli_created,
            LocalDaemonResponse::TerminalPairingLinkCreated { pairing }
                if pairing.terminal_type == TerminalType::Cli
        ));

        let mut self_hosted_config = crate::config::DaemonConfig::for_tests();
        self_hosted_config.user_config.state.path = Some(
            root.path()
                .join("self-hosted-state.db")
                .display()
                .to_string(),
        );
        self_hosted_config.relay_url = Some("ws://operator-relay.example.test".into());
        self_hosted_config.relay_token = Some("operator-test-token".into());
        self_hosted_config.cloud_relay = None;
        let self_hosted_app = crate::app::DaemonApp::bootstrap(self_hosted_config).unwrap();
        let self_hosted_projection = self_hosted_app.config_projection_store();
        let self_hosted_router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            std::sync::Arc::new(tokio::sync::Mutex::new(self_hosted_app)),
            1,
        );
        let self_hosted_runtime = self_hosted_router.runtime_state();

        for terminal_type in [Some(TerminalType::Web), None] {
            let created = execute_create_terminal_pairing_link_request(
                &self_hosted_runtime,
                &self_hosted_projection,
                None,
                CreateTerminalPairingLinkRequest {
                    terminal_type,
                    alias: None,
                    expires_in_ms: None,
                },
            )
            .await
            .expect("self-hosted machine must keep creating pairing links");
            assert!(matches!(
                created,
                LocalDaemonResponse::TerminalPairingLinkCreated { .. }
            ));
        }
    }
}
