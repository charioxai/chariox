//! Native Antigravity copy over the public source router and encrypted relay transaction.
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use super::*;
use crate::account_profile::{ProviderAccountAuthState, ProviderAccountProfileRegistry};

fn write_fake_agy_cli(path: &Path) {
    let script = r#"#!/bin/sh
IFS= read -r _ || exit 1
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"agentInfo":{"version":"1.5.24"}}}'
IFS= read -r _ || exit 1
if [ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = "1" ] && [ -s "$GEMINI_HOME/antigravity-acp/antigravity-oauth-token" ] && [ -s "$GEMINI_HOME/antigravity-acp/jetski_state.pbtxt" ] && grep -q "refresh_token" "$GEMINI_HOME/antigravity-acp/antigravity-oauth-token"; then
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"currentModelId":"gemini-4-flash","availableModels":[{"modelId":"gemini-4-flash","name":"Gemini 4 Flash"}]}}}'
else
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}'
fi
"#;
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn source_antigravity_login(
    profiles: &ProviderAccountProfileRegistry,
    label: &str,
    oauth_creds: &[u8],
    user_settings: &[u8],
) -> (String, PathBuf) {
    let profile = profiles
        .create_managed("local", "antigravity", label)
        .unwrap();
    let environment = profiles
        .resolve_environment("local", "antigravity", &profile.profile_id)
        .unwrap();
    let gemini_dir = PathBuf::from(&environment[crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV]);
    let auth_dir = gemini_dir.join("antigravity-acp");
    std::fs::create_dir_all(&auth_dir).unwrap();
    std::fs::write(auth_dir.join("antigravity-oauth-token"), oauth_creds).unwrap();
    std::fs::write(auth_dir.join("jetski_state.pbtxt"), user_settings).unwrap();
    profiles
        .update_observation(
            "local",
            "antigravity",
            &profile.profile_id,
            ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    (profile.profile_id, auth_dir)
}

fn copy_request(source: &str, operation: &str, target: &DaemonConfig) -> serde_json::Value {
    serde_json::json!({"CopyProviderAccountToKernel": {
        "provider": "antigravity",
        "account_profile": source,
        "operation_id": operation,
        "target_kernel_id": target.daemon_id,
        "target_key_thumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&target.relay_public_key),
        "replace": false,
    }})
}

#[test]
fn agy_copy_end_to_end_over_encrypted_relay() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("agy-account-copy", || async {
        let _relay = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let _restore = Environment(vec![
            ("HOME", std::env::var_os("HOME")),
            (
                "CHARIOX_ANTIGRAVITY_BIN",
                std::env::var_os("CHARIOX_ANTIGRAVITY_BIN"),
            ),
            ("CHARIOX_LOG_DIR", std::env::var_os("CHARIOX_LOG_DIR")),
        ]);
        std::env::set_var("HOME", root.join("native-home"));
        std::env::set_var("CHARIOX_LOG_DIR", root.join("logs"));
        let executable = root.join("agy-copy-check");
        write_fake_agy_cli(&executable);
        std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &executable);

        let mut source = config(&root, "agy-source");
        let mut target = config(&root, "agy-target");
        let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_url = format!("http://{}", cloud.local_addr().unwrap());
        source.cloud_relay.as_mut().unwrap().api_url = cloud_url.clone();
        target.cloud_relay.as_mut().unwrap().api_url = cloud_url;
        let peers: Vec<_> = [&source, &target]
            .into_iter()
            .map(|cfg| {
                serde_json::json!({
                    "targetId": cfg.daemon_id,
                    "peer": {
                        "relayRealmId": "copy-realm",
                        "machineId": cfg.host_machine_id,
                        "kernelId": cfg.daemon_id,
                        "relayPublicKey": cfg.relay_public_key,
                        "keyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&cfg.relay_public_key),
                    }
                })
            })
            .collect();
        let (stop_cloud, mut stopped_cloud) = watch::channel(false);
        let cloud_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                tokio::select! {
                    _ = stopped_cloud.changed() => break,
                    accepted = cloud.accept() => {
                        let (mut socket, _) = accepted.unwrap();
                        let mut buffer = [0u8; 4096];
                        let _ = socket.read(&mut buffer).await.unwrap();
                        let body = serde_json::json!({"peers": peers}).to_string();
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
                (source.relay_token.clone().unwrap(), claim(&source)),
                (target.relay_token.clone().unwrap(), claim(&target)),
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
        let url = format!("ws://{}", listener.local_addr().unwrap());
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
        source.relay_url = Some(url.clone());
        target.relay_url = Some(url.clone());

        let source_app = Arc::new(Mutex::new(DaemonApp::bootstrap(source.clone()).unwrap()));
        let target_app = Arc::new(Mutex::new(DaemonApp::bootstrap(target.clone()).unwrap()));
        let source_state = source_app.lock().await.relay_client_state();
        let target_state = target_app.lock().await.relay_client_state();
        let source_profiles = source_app
            .lock()
            .await
            .provider_account_profile_registry()
            .clone();
        let target_profiles = target_app
            .lock()
            .await
            .provider_account_profile_registry()
            .clone();
        let source_router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            source_app, 16,
        ));
        let target_router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            target_app, 16,
        ));
        let (stop_source, stopped_source) = watch::channel(false);
        let (stop_target, stopped_target) = watch::channel(false);
        let source_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            source_router.clone(),
            source_state,
            stopped_source,
            url.clone(),
            source.relay_token.clone().unwrap(),
        ));
        let target_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            target_router.clone(),
            target_state,
            stopped_target,
            url,
            target.relay_token.clone().unwrap(),
        ));
        wait_for_copy_peer(registry.clone(), &source.daemon_id).await;
        wait_for_copy_peer(registry, &target.daemon_id).await;

        let canary = "synthetic-agy-refresh-canary";
        let oauth = format!(r#"{{"refresh_token":"{canary}","access_token":"synthetic-access"}}"#);
        let settings = b"\x0a\x09agy-proto\xff\x01";
        let (source_id, source_auth_dir) = source_antigravity_login(
            &source_profiles,
            "Mac Antigravity",
            oauth.as_bytes(),
            settings,
        );

        // Notice: neither source nor target Vault is unlocked; Antigravity native-file copy needs no Vault.
        let request = copy_request(&source_id, "agy-copy-1", &target);
        let response = source_request(&source_router, request.clone())
            .await
            .expect("CopyProviderAccountToKernel must copy authenticated Antigravity account");
        assert!(!response.to_string().contains(canary));
        let target_id = response["ProviderAccountCopied"]["receipt"]["account_profile"]
            .as_str()
            .unwrap()
            .to_string();

        let target_env = target_profiles
            .resolve_environment("local", "antigravity", &target_id)
            .unwrap();
        let target_auth_dir =
            PathBuf::from(&target_env[crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV])
                .join("antigravity-acp");
        assert_ne!(source_auth_dir, target_auth_dir);
        let target_oauth = target_auth_dir.join("antigravity-oauth-token");
        let target_settings = target_auth_dir.join("jetski_state.pbtxt");
        assert_eq!(std::fs::read(&target_oauth).unwrap(), oauth.as_bytes());
        assert_eq!(std::fs::read(&target_settings).unwrap(), settings);
        assert_eq!(
            std::fs::symlink_metadata(&target_oauth)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::symlink_metadata(&target_settings)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        let auth_status = source_request(
            &target_router,
            serde_json::json!({
                "GetProviderAuthStatus": {
                    "provider": "antigravity",
                    "account_profile": target_id,
                }
            }),
        )
        .await
        .expect("target GetProviderAuthStatus antigravity must succeed");
        assert_eq!(
            auth_status["ProviderAuthStatus"]["status"]["auth_state"],
            "authenticated"
        );

        // Rejected invalid Antigravity login publishes nothing.
        let (bad_id, _) = source_antigravity_login(&source_profiles, "Rejected", b"{}", settings);
        assert_code(
            source_request(&source_router, copy_request(&bad_id, "agy-bad", &target)).await,
            "provider_account_copy_rejected",
            canary,
        );

        let _ = stop_target.send(true);
        let _ = stop_source.send(true);
        tokio::time::timeout(Duration::from_secs(5), target_task)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), source_task)
            .await
            .unwrap()
            .unwrap();
        let _ = stop_cloud.send(true);
        cloud_task.await.unwrap();
        let _ = stop_relay.send(());
        relay_task.await.unwrap();
    });
}
