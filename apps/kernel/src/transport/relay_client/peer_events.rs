//! Relay peer event ingestion and leased runtime projection emission.

use super::*;

pub(super) async fn pump_leased_projection_events(
    router: &Arc<CommandRouter>,
    state: &Arc<RwLock<RelayClientState>>,
    outgoing_tx: &RelayOutgoingSender,
) {
    let events = match router.relay_try_pump_leased_runtime_projections().await {
        Ok(Some(events)) => events,
        Ok(None) => return,
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.relay",
                "failed to pump leased runtime projections",
                serde_json::json!({
                    "error": error.to_string(),
                }),
            );
            return;
        }
    };
    for (target_daemon_id, event) in events {
        let config = router.relay_config_snapshot();
        let target_public_key =
            match resolve_projection_target_public_key(router, state, &target_daemon_id).await {
                Ok(public_key) => public_key,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.relay",
                        "failed to resolve leased runtime projection target",
                        serde_json::json!({
                            "target_daemon_id": target_daemon_id,
                            "error": error.to_string(),
                        }),
                    );
                    continue;
                }
            };
        let encrypted_event =
            match encrypt_peer_payload(&config.relay_private_key, &target_public_key, &event) {
                Ok(payload) => payload,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.relay",
                        "failed to encrypt leased runtime projection event",
                        serde_json::json!({
                            "target_daemon_id": target_daemon_id,
                            "error": error.to_string(),
                        }),
                    );
                    continue;
                }
            };
        let peer_direct = Arc::clone(&state.read().await.peer_direct);
        if peer_direct.try_send_peer_event(&target_daemon_id, &target_public_key, &encrypted_event)
        {
            continue;
        }
        peer_direct.ensure_direct_channel_background(
            Some(Arc::clone(router)),
            config,
            Arc::clone(state),
            target_daemon_id.clone(),
            target_public_key,
        );
        if let Err(error) = send_outgoing_envelope(
            outgoing_tx,
            RelayEnvelope::DaemonPeerEvent {
                target: ClientTarget {
                    daemon_id: Some(target_daemon_id.clone()),
                    daemon_alias: None,
                },
                encrypted_event,
            },
        ) {
            crate::logging::warn_with_fields(
                "daemon.relay",
                "failed to send leased runtime projection event",
                serde_json::json!({
                    "target_daemon_id": target_daemon_id,
                    "error": error.to_string(),
                }),
            );
        }
    }
}

pub(super) async fn handle_daemon_peer_event(
    router: &Arc<CommandRouter>,
    state: &Arc<RwLock<RelayClientState>>,
    from_daemon_id: &str,
    caller_identity: Option<chariox_relay::protocol::RelayCallerIdentity>,
    encrypted_event: EncryptedRelayPayload,
) -> Result<(), DaemonError> {
    receive_event(
        false,
        router,
        state,
        from_daemon_id,
        caller_identity,
        encrypted_event,
    )
    .await
}

pub(super) async fn receive_event(
    relay: bool,
    router: &Arc<CommandRouter>,
    state: &Arc<RwLock<RelayClientState>>,
    from_daemon_id: &str,
    caller_identity: Option<chariox_relay::protocol::RelayCallerIdentity>,
    encrypted_event: EncryptedRelayPayload,
) -> Result<(), DaemonError> {
    super::sender_identity::validate_optional_daemon_sender(
        caller_identity.as_ref(),
        &encrypted_event,
    )
    .map_err(|error| DaemonError::LocalTransport {
        operation: "validate relay peer event sender",
        message: error.message,
    })?;
    let authenticated_sender = super::sender_identity::require_bound_daemon_sender(
        caller_identity.as_ref(),
        &encrypted_event,
    )
    .is_ok();
    let daemon_private_key = router.relay_private_key();
    let decrypted =
        relay_crypto::decrypt_payload_for_private_key(&daemon_private_key, &encrypted_event)?;
    if let Ok(event) = serde_json::from_slice::<crate::transport::relay_peer::spoken::SpokenEvent>(
        &decrypted.plaintext,
    ) {
        if let Some(identity) = super::sender_identity::spoken_sender(
            relay,
            from_daemon_id,
            caller_identity.as_ref(),
            &encrypted_event,
        ) {
            let runtime = router.runtime_state();
            if runtime.same_owner_peer_user_id(identity).is_some()
                && state.read().await.speech.is_some()
            {
                let sender = decrypted.sender_public_key.as_str();
                {
                    let mut current = state.write().await;
                    refresh_spoken_key(&mut current, from_daemon_id, Some(sender))?;
                }
                let key =
                    resolve_projection_target_public_key(router, state, from_daemon_id).await?;
                if key != sender {
                    return Err(peer_identity_changed(from_daemon_id));
                }
                claim_verified_sender(state, from_daemon_id, sender).await?;
                runtime.receive_spoken(identity, event).await;
            }
        }
        return Ok(());
    }
    let sender_public_key = decrypted.sender_public_key.clone();
    let stable_sender_id = stable_peer_daemon_id(from_daemon_id);
    let verified_sender = authenticated_sender
        || state
            .read()
            .await
            .pinned_peer_public_key(stable_sender_id)
            .as_deref()
            == Some(sender_public_key.as_str());
    if authenticated_sender && !stable_sender_id.trim().is_empty() {
        claim_verified_sender(state, stable_sender_id, &sender_public_key).await?;
    }
    let event =
        serde_json::from_slice::<RelayPeerEvent>(&decrypted.plaintext).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "decode relay peer event",
                message: error.to_string(),
            }
        })?;
    router
        .relay_project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
                peer: crate::runtime::relay_peer_authority::RelayPeerAuthority {
                    kernel_id: stable_sender_id.into(),
                    public_key: sender_public_key,
                    sender_bound: verified_sender,
                    owners_kernel: false,
                },
                expected_binding: None,
                expected_prompt_id: None,
                held_provider_run_id: None,
            },
            event,
        )
        .await?;
    Ok(())
}

fn stable_peer_daemon_id(from_daemon_id: &str) -> &str {
    from_daemon_id
        .split_once(":peer-tmp:daemon-peer-tmp-")
        .map_or(from_daemon_id, |(daemon_id, _)| daemon_id)
}

fn peer_identity_changed(stable_sender_id: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "bind relay peer event sender",
        message: format!("authenticated relay peer `{stable_sender_id}` changed its public key"),
    }
}

async fn claim_verified_sender(
    state: &Arc<RwLock<RelayClientState>>,
    peer: &str,
    key: &str,
) -> Result<(), DaemonError> {
    let pinned = state.read().await.pinned_peer_public_key(peer);
    if pinned.as_deref() != Some(key)
        && !crate::config::DaemonConfig::claim_relay_peer_public_key(peer, key)?
    {
        return Err(peer_identity_changed(peer));
    }
    if !state.write().await.claim_peer_public_key(peer, key) {
        return Err(peer_identity_changed(peer));
    }
    Ok(())
}

// The first outgoing probe refreshes discovery. A verified incoming sender may
// invalidate an old discovery result, but never a key pinned by the owner.
fn refresh_spoken_key(
    state: &mut RelayClientState,
    peer: &str,
    sender: Option<&str>,
) -> Result<(), DaemonError> {
    if let Some(pin) = state.pinned_peer_public_key(peer) {
        if sender.is_some_and(|key| key != pin) {
            return Err(peer_identity_changed(peer));
        }
    } else if sender.is_none() || state.peer_public_key(peer).as_deref() != sender {
        state.forget_peer_public_key(peer);
    }
    Ok(())
}

async fn resolve_projection_target_public_key(
    router: &Arc<CommandRouter>,
    state: &Arc<RwLock<RelayClientState>>,
    target_daemon_id: &str,
) -> Result<String, DaemonError> {
    if let Some(public_key) = state.read().await.peer_public_key(target_daemon_id) {
        return Ok(public_key);
    }
    let config = router.relay_config_snapshot();
    let target_kernel = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let discovery = crate::runtime::cloud_api_client::relay_metadata_discovery_config_for(
            &config,
            target_daemon_id,
        )
        .await?;
        relay_discovery::get_live_kernel(&discovery, target_daemon_id).await
    })
    .await
    .map_err(|_| DaemonError::LocalTransport {
        operation: "resolve relay peer event target",
        message: format!("timed out resolving relay target kernel `{target_daemon_id}`"),
    })??;
    state.write().await.remember_peer_public_key(
        target_daemon_id.to_string(),
        target_kernel.public_key.clone(),
    );
    Ok(target_kernel.public_key)
}

/// Dropping the relay connection invalidates all live speech, including PIN questions.
pub(super) struct SpeechLink {
    _connection: crate::runtime::state::remote_spoken::Connection,
    writer: tokio::task::JoinHandle<()>,
}
impl std::fmt::Debug for SpeechLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SpeechLink")
    }
}
impl Drop for SpeechLink {
    fn drop(&mut self) {
        self.writer.abort();
    }
}

pub(super) fn speech_link(
    router: &Arc<CommandRouter>,
    state: &Arc<RwLock<RelayClientState>>,
    outgoing: RelayOutgoingSender,
) -> SpeechLink {
    let (connection, mut rx) = router.runtime_state().remote_spoken.connect();
    let router = Arc::downgrade(router);
    let state = Arc::downgrade(state);
    let writer = tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            let (Some(router), Some(state)) = (router.upgrade(), state.upgrade()) else {
                break;
            };
            use crate::transport::relay_peer::spoken::{Body, Operation};
            if matches!(&event.body, Body::Request(Operation::Probe)) {
                let mut current = state.write().await;
                if refresh_spoken_key(&mut current, &event.destination, None).is_err() {
                    continue;
                }
            }
            let Ok(key) =
                resolve_projection_target_public_key(&router, &state, &event.destination).await
            else {
                continue;
            };
            let Ok(encrypted_event) =
                encrypt_peer_payload(&router.relay_private_key(), &key, &event)
            else {
                continue;
            };
            let _ = send_outgoing_envelope(
                &outgoing,
                RelayEnvelope::DaemonPeerEvent {
                    target: ClientTarget {
                        daemon_id: Some(event.destination),
                        daemon_alias: None,
                    },
                    encrypted_event,
                },
            );
        }
    });
    SpeechLink {
        _connection: connection,
        writer,
    }
}

#[cfg(all(test, feature = "test-group-surface"))]
mod spoken_key_tests {
    use super::*;

    #[test]
    fn spoken_refresh_forgets_only_unpinned_discovery_keys() {
        let mut state = RelayClientState::default();
        state.remember_peer_public_key("desk".into(), "old".into());
        assert!(refresh_spoken_key(&mut state, "desk", Some("new")).is_ok());
        assert!(state.peer_public_key("desk").is_none());
        state.pin_peer_public_key("desk", "fixed");
        assert!(refresh_spoken_key(&mut state, "desk", Some("new")).is_err());
        assert!(refresh_spoken_key(&mut state, "desk", None).is_ok());
        assert_eq!(state.peer_public_key("desk").as_deref(), Some("fixed"));
    }
}
