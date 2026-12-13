//! Row 957: owner-started push of one named Vault entry from kernel A to kernel B (same owner)
//! over an authenticated encrypted relay.
use super::support::*;
use crate::config::{
    CredentialVaultBackend, PersistedCloudRelayProfile, UserCredentialConfig,
    UserCredentialInjectionConfig, UserCredentialMetadataConfig, UserCredentialSourceConfig,
    UserCredentialUse, VaultUseBinding, VaultUseTarget, VaultValueKind,
};
use crate::local::{KernelConnectionClass, LocalDaemonRequest, OwnerVaultRequest, VaultPassphrase};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::router::CommandRouter;
use crate::secret::CredentialVaultStore;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
use chariox_relay::auth::{
    RelayAction, RelayAuthVerifier, RelaySubjectKind, RelayTokenClaims, ScopedTokenVerifier,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{oneshot, watch, Mutex, RwLock};
use tokio::time::{sleep, Duration};

fn kernel_config(root: &Path, name: &str, owner: &str, realm: &str) -> DaemonConfig {
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = format!("vault-copy-{name}");
    config.host_machine_id = format!("vault-copy-machine-{name}");
    config.user_config_path = root.join(name).join("config.toml");
    config.user_config.state.path = Some(root.join(name).join("state.db").display().to_string());
    config.user_config.history.operational.path =
        Some(root.join(name).join("history.db").display().to_string());
    config.user_config.credential_vault.backend = CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path =
        root.join(name).join("vault.enc").display().to_string();
    config.relay_token = Some(format!("synthetic-vault-copy-{name}"));
    config.relay_heartbeat_ms = 50;
    config.cloud_relay = Some(PersistedCloudRelayProfile {
        api_url: "https://cloud.invalid".into(),
        user_id: owner.into(),
        realm_id: realm.into(),
        kernel_id: Some(config.daemon_id.clone()),
        machine_id: Some(config.host_machine_id.clone()),
        kernel_credential: Some(format!("synthetic-kcred-{name}")),
        kernel_public_key_thumbprint: Some(
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
        ),
        ..Default::default()
    });
    config.with_session_history_root(root.join(name).join("sessions"))
}

fn token_claims(config: &DaemonConfig, owner: &str, realm: &str) -> RelayTokenClaims {
    RelayTokenClaims {
        issuer: "vault-copy-fixture".into(),
        subject: config.daemon_id.clone(),
        subject_kind: RelaySubjectKind::Kernel,
        realm_id: realm.into(),
        allowed_actions: vec![
            RelayAction::DaemonRegister,
            RelayAction::DaemonHeartbeat,
            RelayAction::ClientMetadataRead,
            RelayAction::PeerRequest,
            RelayAction::PacketRoute,
        ],
        allowed_targets: None,
        issued_at_ms: crate::session::unix_epoch_ms(),
        expires_at_ms: crate::session::unix_epoch_ms() + 3_600_000,
        token_id: config.daemon_id.clone(),
        account_id: None,
        organization_id: None,
        user_id: Some(owner.into()),
        device_id: None,
        machine_id: Some(config.host_machine_id.clone()),
        client_id: None,
        session_id: None,
        public_key_thumbprint: Some(crate::runtime::terminal_pairings::public_key_thumbprint(
            &config.relay_public_key,
        )),
        entitlements_version: None,
    }
}

async fn wait_for_peer(
    registry: Arc<RwLock<chariox_relay::server::RelayRegistry>>,
    realm: &str,
    id: &str,
) {
    for _ in 0..200 {
        if registry.read().await.daemon_in_realm(realm, id).is_some() {
            return;
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!("vault-copy peer `{id}` did not register in realm `{realm}`");
}

async fn dispatch_as(
    router: &CommandRouter,
    request: LocalDaemonRequest,
    shape: impl FnOnce(&mut KernelCaller),
) -> Result<serde_json::Value, DaemonError> {
    let mut command = KernelCommand::from_local_request(
        format!("vault-copy-test-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    command.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "vault-copy-test")
        .await;
    shape(&mut command.caller);
    router
        .dispatch(command, request)
        .await
        .map(|response| serde_json::to_value(response).unwrap())
}

fn assert_error_code(result: Result<serde_json::Value, DaemonError>, code: &str, canary: &str) {
    let error = result.expect_err(code);
    let public = crate::transport::kernel_protocol::map_kernel_error(&error);
    assert_eq!(public.code, code, "unexpected error: {error}");
    assert!(
        !format!("{error:?} {error} {public:?}").contains(canary),
        "secret canary leaked into error"
    );
}

#[test]
fn vault_entry_copy_roundtrip_overwrite_lock_and_owner_refusals() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("vault-entry-copy-drill", move || async move {
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let realm = "vault-copy-realm";
        let owner = "vault-copy-owner";
        let other_owner = "vault-copy-stranger";

        let mut source = kernel_config(&root, "source", owner, realm);
        let mut target = kernel_config(&root, "target", owner, realm);
        let mut stranger = kernel_config(&root, "stranger", other_owner, realm);

        let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_url = format!("http://{}", cloud.local_addr().unwrap());
        source.cloud_relay.as_mut().unwrap().api_url = cloud_url.clone();
        target.cloud_relay.as_mut().unwrap().api_url = cloud_url.clone();
        stranger.cloud_relay.as_mut().unwrap().api_url = cloud_url;

        let peers: Vec<_> = [&source, &target]
            .into_iter()
            .map(|cfg| {
                serde_json::json!({
                    "targetId": cfg.daemon_id,
                    "peer": {
                        "relayRealmId": realm,
                        "machineId": cfg.host_machine_id,
                        "kernelId": cfg.daemon_id,
                        "relayPublicKey": cfg.relay_public_key,
                        "keyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&cfg.relay_public_key),
                    }
                })
            })
            .collect();
        let targets: Vec<_> = [&source, &target]
            .into_iter()
            .map(|cfg| {
                serde_json::json!({
                    "daemonId": cfg.daemon_id,
                    "machineId": cfg.host_machine_id,
                    "status": "ONLINE",
                    "alias": null,
                })
            })
            .collect();
        let source_relay_token = source.relay_token.clone().unwrap();
        let omit_target = Arc::new(AtomicBool::new(false));
        let omit_for_server = omit_target.clone();
        let (stop_cloud, mut stopped_cloud) = watch::channel(false);
        let cloud_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                tokio::select! {
                    _ = stopped_cloud.changed() => break,
                    accepted = cloud.accept() => {
                        let (mut socket, _) = accepted.unwrap();
                        let mut buffer = [0u8; 8192];
                        let read = socket.read(&mut buffer).await.unwrap();
                        let req_text = String::from_utf8_lossy(&buffer[..read]);
                        let first_line = req_text.lines().next().unwrap_or("");
                        let body = if first_line.contains("/relay/targets") {
                            serde_json::json!({ "targets": targets }).to_string()
                        } else if first_line.contains("/relay/token") {
                            serde_json::json!({
                                "token": source_relay_token,
                                "expiresAt": "2099-01-01T00:00:00.000Z",
                            })
                            .to_string()
                        } else {
                            let listed = if omit_for_server.load(Ordering::SeqCst) {
                                &peers[..1]
                            } else {
                                &peers[..]
                            };
                            serde_json::json!({ "peers": listed }).to_string()
                        };
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        socket.write_all(reply.as_bytes()).await.unwrap();
                    }
                }
            }
        });

        let verifier = ScopedTokenVerifier::new(
            BTreeMap::from([
                (
                    source.relay_token.clone().unwrap(),
                    token_claims(&source, owner, realm),
                ),
                (
                    target.relay_token.clone().unwrap(),
                    token_claims(&target, owner, realm),
                ),
                (
                    stranger.relay_token.clone().unwrap(),
                    token_claims(&stranger, other_owner, realm),
                ),
            ]),
            BTreeMap::new(),
            None,
        );
        let relay = RelayServer::with_auth_verifier(
            RelayConfig {
                host: "127.0.0.1".into(),
                port: 0,
                shared_token: None,
            },
            RelayAuthVerifier::ScopedToken(verifier),
        );
        let listener = relay.bind_listener().await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let relay_registry = relay.registry();
        let (stop_relay, stopped_relay) = oneshot::channel();
        let relay_task = tokio::spawn(async move {
            relay
                .run_listener_until(listener, async {
                    let _ = stopped_relay.await;
                })
                .await
                .unwrap();
        });

        for cfg in [&mut source, &mut target, &mut stranger] {
            cfg.relay_url = Some(url.clone());
            cfg.cloud_relay.as_mut().unwrap().relay_url = url.clone();
        }

        let source_app = Arc::new(Mutex::new(DaemonApp::bootstrap(source.clone()).unwrap()));
        let target_app = Arc::new(Mutex::new(DaemonApp::bootstrap(target.clone()).unwrap()));
        let stranger_app = Arc::new(Mutex::new(DaemonApp::bootstrap(stranger.clone()).unwrap()));

        let source_state = source_app.lock().await.relay_client_state();
        let target_state = target_app.lock().await.relay_client_state();
        let stranger_state = stranger_app.lock().await.relay_client_state();

        let source_router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            source_app, 16,
        ));
        let target_router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            target_app, 16,
        ));
        let stranger_router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            stranger_app,
            16,
        ));

        let (stop_source, stopped_source) = watch::channel(false);
        let (stop_target, stopped_target) = watch::channel(false);
        let (stop_stranger, stopped_stranger) = watch::channel(false);

        let source_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            source_router.clone(),
            source_state.clone(),
            stopped_source,
            url.clone(),
            source.relay_token.clone().unwrap(),
        ));
        let target_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            target_router.clone(),
            target_state.clone(),
            stopped_target,
            url.clone(),
            target.relay_token.clone().unwrap(),
        ));
        let stranger_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            stranger_router.clone(),
            stranger_state.clone(),
            stopped_stranger,
            url.clone(),
            stranger.relay_token.clone().unwrap(),
        ));

        wait_for_peer(relay_registry.clone(), realm, &source.daemon_id).await;
        wait_for_peer(relay_registry.clone(), realm, &target.daemon_id).await;
        wait_for_peer(relay_registry.clone(), realm, &stranger.daemon_id).await;

        let source_vault = PathBuf::from(&source.user_config.credential_vault.path);
        let target_vault = PathBuf::from(&target.user_config.credential_vault.path);
        crate::secret::create_chariox_encrypted_vault_for_test(&source_vault, "source-pass")
            .unwrap();
        crate::secret::create_chariox_encrypted_vault_for_test(&target_vault, "target-pass")
            .unwrap();
        crate::secret::unlock_chariox_encrypted_vault(
            &source_vault,
            "source-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        crate::secret::unlock_chariox_encrypted_vault(
            &target_vault,
            "target-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();

        let canary = "canary-r957-never-echo-9f21a0b7";
        let canary_v2 = "canary-r957-replaced-0c44e981";
        let created = dispatch_as(
            &source_router,
            LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Create {
                name: "API token".into(),
                kind: "API key".into(),
                use_binding: VaultUseBinding {
                    value_kind: VaultValueKind::Secret,
                    target: VaultUseTarget::Site {
                        origin: "https://api.example.invalid".into(),
                    },
                },
                value: VaultPassphrase::new(canary),
            }),
            |_| {},
        )
        .await
        .unwrap();
        let source_id = created["OwnerVault"]["result"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let target_thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(&target.relay_public_key);

        // 1. Non-owner agent client is refused at the owner gate.
        let agent_copy = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::CopyToKernel {
            id: source_id.clone(),
            target_kernel_id: target.daemon_id.clone(),
            target_key_thumbprint: Some(target_thumbprint.clone()),
            target_name: Some("copied-api-token".into()),
            overwrite: false,
        });
        assert_error_code(
            dispatch_as(&source_router, agent_copy, |caller| {
                caller.connection_class = Some(KernelConnectionClass::KernelAgent);
            })
            .await,
            "vault_owner_only",
            canary,
        );

        // 2. Wrong target key thumbprint is refused before reading/sending the value.
        assert_error_code(
            dispatch_as(
                &source_router,
                LocalDaemonRequest::OwnerVault(OwnerVaultRequest::CopyToKernel {
                    id: source_id.clone(),
                    target_kernel_id: target.daemon_id.clone(),
                    target_key_thumbprint: Some("0".repeat(64)),
                    target_name: Some("copied-api-token".into()),
                    overwrite: false,
                }),
                |_| {},
            )
            .await,
            "vault_copy_unauthorized",
            canary,
        );

        // 3. Different-owner target kernel is refused on source directory check.
        assert_error_code(
            dispatch_as(
                &source_router,
                LocalDaemonRequest::OwnerVault(OwnerVaultRequest::CopyToKernel {
                    id: source_id.clone(),
                    target_kernel_id: stranger.daemon_id.clone(),
                    target_key_thumbprint: None,
                    target_name: Some("copied-api-token".into()),
                    overwrite: false,
                }),
                |_| {},
            )
            .await,
            "vault_copy_unauthorized",
            canary,
        );

        // 4. Locked source Vault is refused with `vault_locked`.
        crate::secret::lock_chariox_encrypted_vault(&source_vault).unwrap();
        assert_error_code(
            dispatch_as(
                &source_router,
                LocalDaemonRequest::OwnerVault(OwnerVaultRequest::CopyToKernel {
                    id: source_id.clone(),
                    target_kernel_id: target.daemon_id.clone(),
                    target_key_thumbprint: Some(target_thumbprint.clone()),
                    target_name: Some("copied-api-token".into()),
                    overwrite: false,
                }),
                |_| {},
            )
            .await,
            "vault_locked",
            canary,
        );
        crate::secret::unlock_chariox_encrypted_vault(
            &source_vault,
            "source-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();

        // 5. Locked target Vault is refused with `vault_target_locked` and stores nothing on B.
        crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
        assert_error_code(
            dispatch_as(
                &source_router,
                LocalDaemonRequest::OwnerVault(OwnerVaultRequest::CopyToKernel {
                    id: source_id.clone(),
                    target_kernel_id: target.daemon_id.clone(),
                    target_key_thumbprint: Some(target_thumbprint.clone()),
                    target_name: Some("copied-api-token".into()),
                    overwrite: false,
                }),
                |_| {},
            )
            .await,
            "vault_target_locked",
            canary,
        );
        assert!(crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .get("copied-api-token")
            .unwrap()
            .is_none());
        crate::secret::unlock_chariox_encrypted_vault(
            &target_vault,
            "target-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();

        // 6. Happy path: copy A -> B under `copied-api-token`.
        let copied = dispatch_as(
            &source_router,
            LocalDaemonRequest::OwnerVault(OwnerVaultRequest::CopyToKernel {
                id: source_id.clone(),
                target_kernel_id: target.daemon_id.clone(),
                target_key_thumbprint: Some(target_thumbprint.clone()),
                target_name: Some("copied-api-token".into()),
                overwrite: false,
            }),
            |_| {},
        )
        .await
        .unwrap();
        assert!(
            !copied.to_string().contains(canary),
            "copy response must never echo the secret value"
        );
        assert_eq!(
            copied["OwnerVault"]["result"],
            serde_json::json!({
                "action": "copied_to_kernel",
                "source_id": source_id,
                "target_kernel_id": target.daemon_id,
                "target_id": "copied-api-token",
            })
        );

        // Lock source Vault completely; B still resolves its own copy independently (Rule 8).
        crate::secret::lock_chariox_encrypted_vault(&source_vault).unwrap();
        let target_store =
            crate::secret::CharioxEncryptedCredentialVaultStore::new(target_vault.clone());
        assert_eq!(
            target_store
                .get_secret("chariox", "copied-api-token")
                .unwrap(),
            canary
        );
        let registered = crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .get("copied-api-token")
            .unwrap()
            .expect("copied credential registered on target");
        assert_eq!(registered.allowed_hosts, vec!["api.example.invalid"]);
        assert_eq!(registered.allowed_uses, vec![UserCredentialUse::Http]);
        let yaml_path = crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .path_for("copied-api-token")
            .unwrap();
        assert!(
            !std::fs::read_to_string(&yaml_path)
                .unwrap()
                .contains(canary),
            "credential YAML must never contain the secret value"
        );

        // Activity on target records the copy without any value.
        let target_activity = dispatch_as(
            &target_router,
            LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Activity {
                id: "copied-api-token".into(),
            }),
            |_| {},
        )
        .await
        .unwrap();
        let activity_json = target_activity.to_string();
        assert!(activity_json.contains(&source.daemon_id));
        assert!(!activity_json.contains(canary));

        // 7. Overwrite guard: overwrite=false refuses and preserves value; overwrite=true updates.
        crate::secret::unlock_chariox_encrypted_vault(
            &source_vault,
            "source-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        dispatch_as(
            &source_router,
            LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Replace {
                id: source_id.clone(),
                value: VaultPassphrase::new(canary_v2),
            }),
            |_| {},
        )
        .await
        .unwrap();

        assert_error_code(
            dispatch_as(
                &source_router,
                LocalDaemonRequest::OwnerVault(OwnerVaultRequest::CopyToKernel {
                    id: source_id.clone(),
                    target_kernel_id: target.daemon_id.clone(),
                    target_key_thumbprint: Some(target_thumbprint.clone()),
                    target_name: Some("copied-api-token".into()),
                    overwrite: false,
                }),
                |_| {},
            )
            .await,
            "vault_entry_exists",
            canary_v2,
        );
        assert_eq!(
            target_store
                .get_secret("chariox", "copied-api-token")
                .unwrap(),
            canary
        );

        let replaced = dispatch_as(
            &source_router,
            LocalDaemonRequest::OwnerVault(OwnerVaultRequest::CopyToKernel {
                id: source_id.clone(),
                target_kernel_id: target.daemon_id.clone(),
                target_key_thumbprint: Some(target_thumbprint.clone()),
                target_name: Some("copied-api-token".into()),
                overwrite: true,
            }),
            |_| {},
        )
        .await
        .unwrap();
        assert!(!replaced.to_string().contains(canary_v2));
        assert_eq!(
            target_store
                .get_secret("chariox", "copied-api-token")
                .unwrap(),
            canary_v2
        );

        // 8. Direct peer push from a DIFFERENT owner kernel is refused by B.
        let forged_entry = crate::secret::seal_vault_entry_copy(
            &stranger.daemon_id,
            &stranger.relay_private_key,
            &target.daemon_id,
            &target.relay_public_key,
            &UserCredentialConfig {
                id: "forged-source".into(),
                description: Some("Forged".into()),
                source: UserCredentialSourceConfig::Vault {
                    key: "forged-source".into(),
                },
                allowed_hosts: vec!["api.example.invalid".into()],
                allowed_uses: vec![UserCredentialUse::Http],
                injection: UserCredentialInjectionConfig::Header {
                    name: "Authorization".into(),
                    value: "Bearer ${secret}".into(),
                },
                metadata: Some(UserCredentialMetadataConfig::default()),
            },
            "forged-target",
            "forged-secret-value",
        )
        .unwrap();
        let stranger_reply =
            crate::transport::relay_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
                &stranger,
                &stranger_state,
                ClientTarget {
                    daemon_id: Some(target.daemon_id.clone()),
                    daemon_alias: None,
                },
                &target.relay_public_key,
                RelayPeerRequest::InstallVaultEntryCopy {
                    entry: forged_entry,
                    overwrite: false,
                },
                Duration::from_secs(10),
            )
            .await
            .unwrap();
        assert!(
            matches!(
                &stranger_reply,
                RelayPeerResponse::VaultEntryCopyFailed { code, .. } if code == "vault_copy_unauthorized"
            ),
            "different-owner peer must be refused: {stranger_reply:?}"
        );
        assert!(crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .get("forged-target")
            .unwrap()
            .is_none());

        // 9. Provider credential entry is refused (use Provider Accounts copy instead).
        let provider_entry = UserCredentialConfig {
            id: "provider-login-test".into(),
            description: Some("Provider login".into()),
            source: UserCredentialSourceConfig::Vault {
                key: "provider-login-test".into(),
            },
            allowed_hosts: vec![],
            allowed_uses: vec![UserCredentialUse::Provider],
            injection: UserCredentialInjectionConfig::Provider,
            metadata: None,
        };
        crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .upsert(provider_entry)
            .unwrap();
        crate::secret::CharioxEncryptedCredentialVaultStore::new(source_vault.clone())
            .set_secret("chariox", "provider-login-test", "provider-secret-canary")
            .unwrap();
        assert_error_code(
            dispatch_as(
                &source_router,
                LocalDaemonRequest::OwnerVault(OwnerVaultRequest::CopyToKernel {
                    id: "provider-login-test".into(),
                    target_kernel_id: target.daemon_id.clone(),
                    target_key_thumbprint: Some(target_thumbprint),
                    target_name: Some("provider-copy-attempt".into()),
                    overwrite: false,
                }),
                |_| {},
            )
            .await,
            "vault_copy_invalid",
            "provider-secret-canary",
        );

        let _ = stop_source.send(true);
        let _ = stop_target.send(true);
        let _ = stop_stranger.send(true);
        let _ = stop_cloud.send(true);
        let _ = stop_relay.send(());
        let _ = source_task.await;
        let _ = target_task.await;
        let _ = stranger_task.await;
        let _ = cloud_task.await;
        let _ = relay_task.await;
    });
}
