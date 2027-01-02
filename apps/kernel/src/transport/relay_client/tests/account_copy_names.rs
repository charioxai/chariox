// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1864: a copied account keeps its own name on the receiving machine across a real
//! two-kernel authenticated relay transfer, without appending `(<machine>)` and without
//! losing a custom name when `label_source` is omitted.
use super::*;
use crate::account_profile::{ProviderAccountAuthState, ProviderAccountProfileRegistry};
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;

const LOGIN: &str = "sk-ant-oat01-SYNTHETIC-ROW1864-NEVER-PUBLISH";
const REALM: &str = "copy-realm";

struct PeerKernel {
    config: DaemonConfig,
    router: Arc<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    profiles: ProviderAccountProfileRegistry,
    stop: watch::Sender<bool>,
    connector: tokio::task::JoinHandle<()>,
}

impl PeerKernel {
    async fn start(config: DaemonConfig) -> Self {
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap()));
        let state = app.lock().await.relay_client_state();
        let profiles = app.lock().await.provider_account_profile_registry().clone();
        crate::secret::unlock_chariox_encrypted_vault(
            Path::new(&config.user_config.credential_vault.path),
            "fixture-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(app, 16));
        let (stop, stopped) = watch::channel(false);
        let connector = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            router.clone(),
            state.clone(),
            stopped,
            config.relay_url.clone().unwrap(),
            config.relay_token.clone().unwrap(),
        ));
        Self {
            config,
            router,
            state,
            profiles,
            stop,
            connector,
        }
    }

    fn key(&self) -> String {
        crate::runtime::terminal_pairings::public_key_thumbprint(&self.config.relay_public_key)
    }

    async fn listed_label(&self, profile_id: &str) -> String {
        let listed = source_request(
            &self.router,
            serde_json::json!({ "ListProviderAccountProfiles": { "provider": "claude" } }),
        )
        .await
        .unwrap();
        listed["ProviderAccountProfilesListed"]["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["profile_id"].as_str() == Some(profile_id))
            .and_then(|entry| entry["label"].as_str())
            .map(str::to_string)
            .unwrap_or_else(|| panic!("copied profile {profile_id} missing from list: {listed}"))
    }

    async fn stop(self) {
        let _ = self.stop.send(true);
        tokio::time::timeout(Duration::from_secs(5), self.connector)
            .await
            .unwrap()
            .unwrap();
        let vault = PathBuf::from(&self.config.user_config.credential_vault.path);
        crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    }
}

async fn serve_labeled_directory(
    listener: tokio::net::TcpListener,
    entries: Vec<(DaemonConfig, &'static str)>,
    mut stopped: watch::Receiver<bool>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    loop {
        let mut socket = tokio::select! {
            _ = stopped.changed() => return,
            accepted = listener.accept() => accepted.unwrap().0,
        };
        let mut buffer = [0u8; 8192];
        let _ = socket.read(&mut buffer).await.unwrap();
        let peers: Vec<_> = entries
            .iter()
            .map(|(kernel, label)| {
                let enrollment = kernel.cloud_relay.as_ref().unwrap();
                serde_json::json!({
                    "targetId": kernel.daemon_id,
                    "label": label,
                    "peer": {
                        "relayRealmId": enrollment.realm_id,
                        "machineId": kernel.host_machine_id,
                        "kernelId": kernel.daemon_id,
                        "relayPublicKey": kernel.relay_public_key,
                        "keyThumbprint": enrollment.kernel_public_key_thumbprint
                    }
                })
            })
            .collect();
        let body = serde_json::json!({ "peers": peers }).to_string();
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(reply.as_bytes()).await.unwrap();
    }
}

async fn wait_until_copyable_count(
    registry: &Arc<RwLock<chariox_relay::server::RelayRegistry>>,
    kernel: &PeerKernel,
    expected: usize,
) {
    for _ in 0..400 {
        let count = registry
            .read()
            .await
            .daemon_in_realm(REALM, &kernel.config.daemon_id)
            .map(|registration| {
                registration
                    .provider_accounts
                    .iter()
                    .filter(|account| account.copyable)
                    .count()
            })
            .unwrap_or(0);
        if count >= expected {
            return;
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "{} did not publish {expected} copyable accounts",
        kernel.config.daemon_id
    );
}

#[test]
fn row1864_two_kernel_account_copy_preserves_account_name_without_machine_suffix() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row1864-two-kernel-account-name", || async {
        let _relay = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let _restore = Environment(
            ["HOME", "CHARIOX_CLAUDE_BIN", "CHARIOX_LOG_DIR"]
                .map(|name| (name, std::env::var_os(name)))
                .into(),
        );
        let claude = root.join("claude");
        std::fs::write(
            &claude,
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 2.2.0; exit 0; fi\nprintf '%s\\n' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"num_turns\":1,\"usage\":{\"output_tokens\":7},\"result\":\"OK\"}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("HOME", root.join("native-home"));
        std::env::set_var("CHARIOX_LOG_DIR", root.join("logs"));
        std::env::set_var("CHARIOX_CLAUDE_BIN", &claude);

        let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", cloud.local_addr().unwrap());
        let mut home_cfg = config(&root, "home-1864");
        let mut worker_cfg = config(&root, "worker-1864");
        home_cfg.cloud_relay.as_mut().unwrap().api_url = api_url.clone();
        worker_cfg.cloud_relay.as_mut().unwrap().api_url = api_url;

        let verifier = ScopedTokenVerifier::new(
            BTreeMap::from([
                (home_cfg.relay_token.clone().unwrap(), claim(&home_cfg)),
                (worker_cfg.relay_token.clone().unwrap(), claim(&worker_cfg)),
            ]),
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
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let registry = relay.registry();
        let (stop_relay, stopped_relay) = oneshot::channel();
        let relay_task = tokio::spawn(async move {
            relay
                .run_listener_until(listener, async {
                    let _ = stopped_relay.await;
                })
                .await
                .unwrap();
        });
        let (stop_cloud, stopped_cloud) = watch::channel(false);
        let cloud_task = tokio::spawn(serve_labeled_directory(
            cloud,
            vec![
                (home_cfg.clone(), "mach-home-1864"),
                (worker_cfg.clone(), "mach-worker-1864"),
            ],
            stopped_cloud,
        ));
        home_cfg.relay_url = Some(relay_url.clone());
        worker_cfg.relay_url = Some(relay_url);

        let home = PeerKernel::start(home_cfg).await;
        let worker = PeerKernel::start(worker_cfg).await;
        wait_for_copy_peer(registry.clone(), &home.config.daemon_id).await;
        wait_for_copy_peer(registry.clone(), &worker.config.daemon_id).await;
        wait_until_connected(&home.state).await;
        wait_until_connected(&worker.state).await;

        // 1. Explicitly renamed account ("Studio Opus") pushed to worker keeps its exact name.
        let studio = home.profiles.create_managed("local", "claude", "").unwrap();
        source_request(
            &home.router,
            serde_json::json!({
                "RenameProviderAccountProfile": {
                    "provider": "claude",
                    "account_profile": studio.profile_id,
                    "label": "Studio Opus",
                    "everywhere": false
                }
            }),
        )
        .await
        .unwrap();
        source_request(
            &home.router,
            serde_json::json!({
                "SetProviderAccountCredential": {
                    "provider": "claude",
                    "account_profile": studio.profile_id,
                    "value": format!("{LOGIN}-studio"),
                    "overwrite": false
                }
            }),
        )
        .await
        .unwrap();
        home.profiles
            .update_observation(
                "local",
                "claude",
                &studio.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("alice@one.example".into()),
                None,
                None,
                None,
            )
            .unwrap();

        // 2. Automatic email-named account ("carol") pulled by worker keeps "carol" with no machine suffix.
        let auto = home.profiles.create_managed("local", "claude", "").unwrap();
        source_request(
            &home.router,
            serde_json::json!({
                "SetProviderAccountCredential": {
                    "provider": "claude",
                    "account_profile": auto.profile_id,
                    "value": format!("{LOGIN}-carol"),
                    "overwrite": false
                }
            }),
        )
        .await
        .unwrap();
        home.profiles
            .update_observation(
                "local",
                "claude",
                &auto.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("carol@one.example".into()),
                None,
                None,
                None,
            )
            .unwrap();

        wait_until_copyable_count(&registry, &home, 2).await;

        let pushed = source_request(
            &home.router,
            serde_json::json!({
                "CopyProviderAccountToKernel": {
                    "provider": "claude",
                    "account_profile": studio.profile_id,
                    "operation_id": "row1864-push-studio",
                    "target_kernel_id": worker.config.daemon_id,
                    "target_key_thumbprint": worker.key(),
                    "replace": false
                }
            }),
        )
        .await
        .unwrap();
        let pushed_id = pushed["ProviderAccountCopied"]["receipt"]["account_profile"]
            .as_str()
            .unwrap();
        assert_eq!(
            worker.listed_label(pushed_id).await,
            "Studio Opus",
            "pushed copied account must keep its explicit name without (<machine>) suffix"
        );
        worker
            .profiles
            .update_observation(
                "local",
                "claude",
                pushed_id,
                ProviderAccountAuthState::Authenticated,
                Some("alice@one.example".into()),
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            worker.listed_label(pushed_id).await,
            "Studio Opus",
            "refreshing identity on the receiving kernel must keep Studio Opus"
        );

        let pulled = source_request(
            &worker.router,
            serde_json::json!({
                "CopyProviderAccountFromKernel": {
                    "provider": "claude",
                    "account_profile": auto.profile_id,
                    "operation_id": "row1864-pull-carol",
                    "source_kernel_id": home.config.daemon_id,
                    "source_key_thumbprint": home.key(),
                    "replace": false
                }
            }),
        )
        .await
        .unwrap();
        let pulled_id = pulled["ProviderAccountCopied"]["receipt"]["account_profile"]
            .as_str()
            .unwrap();
        assert_eq!(
            worker.listed_label(pulled_id).await,
            "carol",
            "pulled automatic email account must keep its plain name without (<machine>) suffix"
        );

        // 3. Authenticated InstallProviderAccountCopy with missing label_source (None) + email identity
        // must preserve the source account's custom name instead of overwriting it with the email local part.
        let legacy_binding = crate::provider_account_copy::ProviderAccountCopyBinding {
            operation_id: "row1864-legacy-meta".into(),
            provider: "claude".into(),
            source_profile_id: "src-legacy-1864".into(),
            source_kernel_id: home.config.daemon_id.clone(),
            source_key_thumbprint: home.key(),
            target_kernel_id: worker.config.daemon_id.clone(),
            target_key_thumbprint: worker.key(),
            replace: false,
        };
        let caller_identity = chariox_relay::protocol::RelayCallerIdentity {
            realm_id: REALM.into(),
            subject: home.config.daemon_id.clone(),
            subject_kind: RelaySubjectKind::Kernel,
            expires_at_ms: u64::MAX,
            token_id: Some("row1864-legacy-fixture".into()),
            user_id: Some("copy-owner".into()),
            public_key_thumbprint: Some(home.key()),
        };
        let legacy_reply =
            crate::transport::relay_client::peer_requests::send_authenticated_peer_request_for_test(
            &worker.router,
            &worker.state,
            &home.config.daemon_id,
            caller_identity,
            &home.config.relay_private_key,
            &worker.config.relay_public_key,
            RelayPeerRequest::InstallProviderAccountCopy {
                binding: legacy_binding.clone(),
                credential: crate::provider_account_copy::ProviderAccountCopyCredential::new(
                    format!("{LOGIN}-legacy"),
                ),
                token_issued_at_ms: None,
                resume_after_unlock: false,
                account_metadata: Some(
                    crate::provider_account_copy::ProviderAccountCopyMetadata {
                        label: Some("Legacy Studio".into()),
                        label_source: None,
                        label_stamp: None,
                        identity_summary: Some("bob@one.example".into()),
                        provider_account_id: None,
                        lineage_id: Some("lin-row1864-legacy".into()),
                    },
                ),
            },
        )
        .await
        .unwrap();
        let RelayPeerResponse::ProviderAccountCopyInstalled { receipt } = legacy_reply else {
            panic!("expected installed receipt for legacy metadata copy, got {legacy_reply:?}");
        };
        assert_eq!(
            worker.listed_label(&receipt.account_profile).await,
            "Legacy Studio",
            "copied account arriving with label_source=None must keep its custom name"
        );
        worker
            .profiles
            .update_observation(
                "local",
                "claude",
                &receipt.account_profile,
                ProviderAccountAuthState::Authenticated,
                Some("bob@one.example".into()),
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            worker.listed_label(&receipt.account_profile).await,
            "Legacy Studio",
            "refreshing identity after label_source=None copy must keep Legacy Studio"
        );

        home.stop().await;
        worker.stop().await;
        let _ = stop_cloud.send(true);
        cloud_task.await.unwrap();
        let _ = stop_relay.send(());
        relay_task.await.unwrap();
    });
}
