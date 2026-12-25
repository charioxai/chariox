//! MP-08 / MP-10 / MP-11 focused protocol-491 drill: actual terminal WebSocket frames,
//! ordinary kernel router and provider-native export with synthetic credentials.
use super::*;
use crate::config::PersistedCloudRelayProfile;
use crate::local::ProviderAccountTransferProfile;

#[test]
fn provider_account_portability_websocket_drill() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let root = std::env::temp_dir().join(format!("chx-kp-{:x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf, bool);
    impl Cleanup {
        fn dir(path: PathBuf) -> Self {
            Self(path, true)
        }
        fn optional_dir(path: PathBuf) -> Self {
            Self(path, false)
        }
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if self.1 {
                std::fs::remove_dir_all(&self.0).unwrap();
            } else {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }
    let _cleanup = Cleanup::dir(root.clone());
    // The kernel creates and owns the socket's directory, so the socket cannot sit in /tmp itself.
    let socket_dir = Path::new("/tmp").join(format!("chx-kp-{:x}", rand::random::<u64>()));
    let socket = socket_dir.join("kernel.sock");
    let _socket_cleanup = Cleanup::optional_dir(socket_dir);
    std::env::set_var("CHARIOX_HOME", &root);
    tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(16 * 1024 * 1024).build().unwrap().block_on(async {
        let tcp = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let addr = tcp.local_addr().unwrap();
        let mcp = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let mut config = daemon_config_for_runtime_mcp_listener(&mcp);
        // A socket file holds no data but its path must fit Unix sun_path, which a
        // builder's long TMPDIR plus the isolated child's nesting can exceed.
        config.local_socket_path = socket.clone();
        config.user_config.state.path = Some(root.join("state.db").to_string_lossy().into());
        config.user_config_path = root.join("config.toml");
        let vault_path = root.join("vault.enc");
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = vault_path.display().to_string();
        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "test-only-vault-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            api_url: "http://127.0.0.1:1".into(), user_id: "owner".into(), realm_id: "realm-a".into(),
            kernel_id: Some(config.daemon_id.clone()), kernel_credential: Some("synthetic-kernel-only".into()),
            cloud_session_token: None, ..Default::default()
        });
        let vault_config = config.clone();
        let app = DaemonApp::bootstrap(config).unwrap();
        let profiles = app.provider_account_profile_registry();
        let mut accounts = Vec::new();
        let mut removers: Vec<Box<dyn FnOnce()>> = Vec::new();
        for provider in ["codex", "claude", "opencode"] {
            let profile = profiles.create_managed(DEFAULT_LOCAL_USER_ID, provider, "Synthetic").unwrap();
            let environment = profiles.resolve_environment(DEFAULT_LOCAL_USER_ID, provider, &profile.profile_id).unwrap();
            match provider {
                "codex" => {
                    let path = Path::new(&environment["CODEX_HOME"]).join("auth.json");
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(&path, br#"{"token":"synthetic-codex-only"}"#).unwrap();
                    removers.push(Box::new(move || std::fs::remove_file(path).unwrap()));
                }
                "claude" => {
                    // Row #457: Claude travels only via a Vault setup token; native .credentials.json
                    // alone must still fail preflight once the Vault setup token is removed.
                    let native_path = Path::new(&environment["CLAUDE_CONFIG_DIR"]).join(".credentials.json");
                    std::fs::create_dir_all(native_path.parent().unwrap()).unwrap();
                    std::fs::write(&native_path, br#"{"claudeAiOauth":{"refreshToken":"synthetic-claude-only"}}"#).unwrap();
                    crate::provider::store_provider_account_credential(
                        &vault_config,
                        DEFAULT_LOCAL_USER_ID,
                        "claude",
                        &profile.profile_id,
                        "sk-ant-oat01-TESTONLY-synthetic-claude-only-aaaaaaaaaaaaaaaaaaaaaaaaaa",
                        false,
                    )
                    .unwrap();
                    let cfg = vault_config.clone();
                    let profile_id = profile.profile_id.clone();
                    removers.push(Box::new(move || {
                        crate::provider::remove_provider_account_credential(
                            &cfg,
                            DEFAULT_LOCAL_USER_ID,
                            "claude",
                            &profile_id,
                        )
                        .unwrap();
                    }));
                }
                _ => {
                    let path = Path::new(&environment["XDG_DATA_HOME"]).join("opencode/credentials.json");
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(&path, br#"[{"id":"cred_synthetic","integrationID":"synthetic","value":{"type":"key","key":"synthetic-opencode-only"}}]"#).unwrap();
                    removers.push(Box::new(move || std::fs::remove_file(path).unwrap()));
                }
            }
            accounts.push(ProviderAccountTransferProfile {provider: provider.into(), account_profile: profile.profile_id});
        }
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(Arc::new(Mutex::new(app)), 16));
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(run_kernel_websocket_server_with_bound_listeners(
            router, adopt_std_listener(tcp, "tcp").unwrap(), adopt_std_listener(mcp, "mcp").unwrap(),
            KernelLocalAuth::LocalToken(Arc::new(local_auth::LocalTokenAuth::new("synthetic-terminal-only".into()))),
            async { let _ = stopped.await; }
        ));
        let mut upgrade = format!("ws://{addr}/kernel").into_client_request().unwrap();
        upgrade.headers_mut().insert(AUTHORIZATION, HeaderValue::from_static("Bearer synthetic-terminal-only"));
        let (mut socket, _) = connect_async(upgrade).await.unwrap();
        let result = async {
            for (index, remove_credential) in removers.into_iter().enumerate() {
                let mut remove_credential = Some(remove_credential);
                for missing in [false, true] {
                    if missing { remove_credential.take().unwrap()(); }
                    let request_id = format!("portability-{index}-{missing}");
                    let request = serde_json::json!({"type":"request", "request_id":request_id, "request":{"PreflightProviderAccountPortability":{"providerAccounts":{"kind":"selected", "accounts":&accounts[index..]}, "kernelContext":"empty"}}});
                    socket.send(Message::Text(request.to_string().into())).await.unwrap();
                    let frame: Value = loop {
                        let message = timeout(Duration::from_secs(5), socket.next()).await.unwrap().unwrap().unwrap();
                        let Message::Text(text) = message else {continue};
                        let frame: Value = serde_json::from_str(&text).unwrap();
                        if frame["type"] == "response" && frame["request_id"] == request_id {break frame;}
                    };
                    if !missing {
                        assert!(frame["error"].is_null());
                        assert_eq!(frame["response"], serde_json::json!({"ProviderAccountPortabilityPreflightPassed":{}}));
                    } else {
                        assert!(frame["response"].is_null());
                        // The first account of the selection is the one that lost its login. Claude travels only as a
                        // setup token, so its refusal names that instead of another sign-in.
                        let refusal = if accounts[index].provider == "claude" {
                            "has no transferable credentials; create a Claude setup token in Provider Accounts first"
                        } else {
                            "cannot be copied as it is"
                        };
                        let message = frame["error"]["message"].as_str().unwrap();
                        assert!(message.contains(refusal) && message.contains(&accounts[index].account_profile), "{message}");
                        let text = frame.to_string();
                        for marker in ["synthetic-codex-only", "synthetic-claude-only", "synthetic-opencode-only"] {
                            assert!(!text.contains(marker));
                        }
                    }
                }
            }
            socket.close(None).await.unwrap();
        }.await;
        let _ = stop.send(());
        timeout(Duration::from_secs(5), server).await.unwrap().unwrap().unwrap();
        let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);
        result
    });
}
