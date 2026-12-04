use super::*;
use crate::durable_state::{
    app_installation_staging::AppVerifiedInstallationMutation as Install,
    app_publishers::AppPublisherMutation,
    apps::{AppRegistryMutation, AppRegistryOutcome},
};
use chariox_app_runtime::{
    installation::{CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate},
    publisher_trust::TrustDecision,
    release_store::StageBudget,
};

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn setup() -> (Scratch, DurableKernelStateStore) {
    let root =
        std::env::temp_dir().join(format!("client-app-view-{:032x}", rand::random::<u128>()));
    std::fs::create_dir(&root).unwrap();
    let store = DurableKernelStateStore::open_owned(root.join("kernel.db")).unwrap();
    install(&store);
    (Scratch(root), store)
}

fn install(store: &DurableKernelStateStore) {
    install_for(store, "alice", "installed");
}

fn install_for(store: &DurableKernelStateStore, owner: &str, installation_id: &str) {
    let (bytes, publisher) = crate::runtime::app_package_preparation::test_package::package();
    store
        .mutate_app_publisher(
            owner,
            AppPublisherMutation::Enroll {
                publisher: publisher.clone(),
                expected_revision: 0,
                decision: decision("enroll"),
                now_ms: 1,
            },
        )
        .unwrap();
    let trust = store
        .trusted_app_publisher(owner, "com.example", "developer-1")
        .unwrap();
    let verified = chariox_app_package::verify_app(
        &bytes,
        &chariox_app_package::VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher],
        ),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &verified,
            &bytes,
            StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&verified, &trust).unwrap();
    let AppRegistryOutcome::Update(update) = store
        .mutate_verified_app_installation(
            owner,
            Install::CreateAndStage {
                installation_id: installation_id.into(),
                candidate,
                now_ms: 2,
            },
        )
        .unwrap()
    else {
        panic!("staged")
    };
    for mutation in [
        AppRegistryMutation::Decide {
            token: update.token.clone(),
            decision: CapabilityDecision::Approved {
                approval: CapabilityApproval {
                    decision_id: "approve".into(),
                    authority_ref: "kernel-test".into(),
                },
            },
            now_ms: 3,
        },
        AppRegistryMutation::Quiesce {
            token: update.token.clone(),
            now_ms: 4,
        },
        AppRegistryMutation::MarkPrepared {
            token: update.token.clone(),
            now_ms: 5,
        },
    ] {
        store.mutate_app_installation(owner, mutation).unwrap();
    }
    store
        .mutate_verified_app_installation(
            owner,
            Install::Commit {
                token: update.token,
                now_ms: 6,
            },
        )
        .unwrap();
}
fn decision(id: &str) -> TrustDecision {
    TrustDecision {
        decision_id: id.into(),
        authority_ref: "kernel-test".into(),
    }
}
fn test_vault_config() -> UserCredentialVaultConfig {
    UserCredentialVaultConfig {
        backend: crate::config::CredentialVaultBackend::ProcessMemory,
        ..Default::default()
    }
}
fn open(views: &ClientAppViews, store: &DurableKernelStateStore) -> Descriptor {
    let Response::Opened(view) = views
        .handle(
            store,
            &test_vault_config(),
            "alice",
            Request::Open {
                installation_id: "installed".into(),
            },
        )
        .unwrap()
    else {
        panic!("opened")
    };
    *view
}
fn read(id: &str, offset: u32, max_bytes: u32) -> Request {
    Request::Read {
        view_id: id.into(),
        offset,
        max_bytes,
    }
}

#[tokio::test]
async fn client_app_view_delivery_uses_signed_controls_and_bounded_generation_lease() {
    let (_scratch, store) = setup();
    let views = ClientAppViews::default();
    let view = open(&views, &store);
    let subject = serde_json::json!({ "schema": "chariox.package-signature.v2",
        "manifest": serde_json::from_str::<serde_json::Value>(&view.bundle.manifest).unwrap(),
        "inventory": serde_json::from_str::<serde_json::Value>(&view.bundle.inventory).unwrap() });
    use ed25519_dalek::Verifier;
    let key: [u8; 32] = BASE64
        .decode(&view.trust.public_key)
        .unwrap()
        .try_into()
        .unwrap();
    let signature = BASE64
        .decode(view.bundle.signature["value"].as_str().unwrap())
        .unwrap();
    ed25519_dalek::VerifyingKey::from_bytes(&key)
        .unwrap()
        .verify(
            &serde_json::to_vec(&subject).unwrap(),
            &ed25519_dalek::Signature::from_slice(&signature).unwrap(),
        )
        .unwrap();
    let vault_cfg = test_vault_config();
    let mut bytes = Vec::new();
    loop {
        let Response::Chunk {
            offset,
            body_base64,
            eof,
            ..
        } = views
            .handle(
                &store,
                &vault_cfg,
                "alice",
                read(&view.view_id, bytes.len() as u32, 7),
            )
            .unwrap()
        else {
            panic!("chunk")
        };
        assert_eq!(offset as usize, bytes.len());
        let part = BASE64.decode(body_base64).unwrap();
        assert!(part.len() <= 7);
        bytes.extend(part);
        if eof {
            break;
        }
    }
    assert_eq!(bytes, b"<!doctype html><title>prepared</title>");
    assert!(matches!(
        views.handle(&store, &vault_cfg, "alice", read(&view.view_id, 0, 0)),
        Err(Error::InvalidRequest)
    ));
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "alice",
            read(&view.view_id, 0, MAX_CHUNK_BYTES + 1)
        ),
        Err(Error::InvalidRequest)
    ));
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "alice",
            read(&view.view_id, bytes.len() as u32, 1)
        ),
        Err(Error::InvalidRequest)
    ));
    assert!(matches!(
        views.handle(&store, &vault_cfg, "bob", read(&view.view_id, 0, 1)),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "bob",
            Request::Close {
                view_id: view.view_id.clone()
            }
        ),
        Err(Error::NotFound)
    ));
    views
        .handle(
            &store,
            &vault_cfg,
            "alice",
            Request::Check {
                view_id: view.view_id.clone(),
            },
        )
        .unwrap();
    let expiration = views
        .deliveries
        .lock()
        .unwrap()
        .get(&view.view_id)
        .unwrap()
        .expiration
        .clone();
    views
        .handle(
            &store,
            &vault_cfg,
            "alice",
            Request::Close {
                view_id: view.view_id.clone(),
            },
        )
        .unwrap();
    tokio::task::yield_now().await;
    assert!(
        expiration.is_finished(),
        "Close cancels the lease timer instead of accumulating tasks"
    );
    assert!(views.deliveries.lock().unwrap().is_empty());
    assert!(matches!(
        views.handle(&store, &vault_cfg, "alice", read(&view.view_id, 0, 1)),
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn client_app_view_delivery_revocation_uninstall_and_expiry_reject_cached_authority() {
    for cause in ["revoke", "uninstall", "expiry"] {
        let (_scratch, store) = setup();
        let vault_cfg = test_vault_config();
        let views = ClientAppViews::default();
        let view = open(&views, &store);
        let generation: u64 = view.generation.parse().unwrap();
        let binding = AppViewBinding {
            owner: "alice".into(),
            installation: "installed".into(),
            generation,
            panel: Default::default(),
            logical_tab: None,
        };
        let user_view = views.user_views.open("alice", binding, "desktop").unwrap();
        views
            .user_views
            .lease("alice", &user_view.view_id, tokio::time::Instant::now());
        let Response::VaultFieldRegistered { field_handle, .. } = views
            .handle(
                &store,
                &vault_cfg,
                "alice",
                Request::RegisterVaultField {
                    view_id: user_view.view_id.clone(),
                    field_name: "pin".into(),
                    field_kind: crate::local::ClientAppViewVaultFieldKind::PaymentSecret,
                },
            )
            .unwrap()
        else {
            panic!("vault field registered")
        };
        match cause {
            "revoke" => {
                store
                    .mutate_app_publisher(
                        "alice",
                        AppPublisherMutation::Revoke {
                            publisher_id: "com.example".into(),
                            key_id: "developer-1".into(),
                            expected_revision: 1,
                            decision: decision("revoke"),
                            now_ms: 9,
                        },
                    )
                    .unwrap();
            }
            "uninstall" => {
                store
                    .mutate_app_installation(
                        "alice",
                        AppRegistryMutation::Uninstall {
                            installation_id: "installed".into(),
                            expected_generation: generation,
                            now_ms: 9,
                        },
                    )
                    .unwrap();
            }
            _ => {
                let mut registry = views.deliveries.lock().unwrap();
                Arc::get_mut(registry.get_mut(&view.view_id).unwrap())
                    .unwrap()
                    .expires = Instant::now();
            }
        }
        assert!(
            matches!(
                views.handle(&store, &vault_cfg, "alice", read(&view.view_id, 0, 1)),
                Err(Error::Conflict)
            ),
            "{cause}"
        );
        assert!(
            views.deliveries.lock().unwrap().is_empty(),
            "{cause} drops its release lease"
        );
        let scope = AppViewVaultScope {
            owner_id: "alice".into(),
            installation_id: "installed".into(),
            view_id: user_view.view_id.clone(),
            generation,
        };
        if cause == "expiry" {
            // Expiring the 60-second ClientAppView asset delivery lease must NOT clear Vault
            // handles for the still-open UserAppView.
            assert!(
                views
                    .vault
                    .validate_handle_for_scope(&scope, &field_handle)
                    .is_ok(),
                "asset delivery expiry must preserve live UserAppView Vault handles"
            );
        } else {
            // Revocation or uninstall invalidates the UserAppView and clears its Vault handles.
            assert!(
                matches!(
                    views.handle(
                        &store,
                        &vault_cfg,
                        "alice",
                        Request::RegisterVaultField {
                            view_id: user_view.view_id.clone(),
                            field_name: "second".into(),
                            field_kind: crate::local::ClientAppViewVaultFieldKind::Password,
                        },
                    ),
                    Err(Error::Conflict)
                ),
                "{cause} rejects UserAppView Vault registration"
            );
            assert!(
                matches!(
                    views.vault.validate_handle_for_scope(&scope, &field_handle),
                    Err(AppViewVaultError::UnknownFieldHandle)
                ),
                "{cause} clears Vault field handles"
            );
        }
    }
}

#[tokio::test]
async fn client_app_view_router_uses_terminal_owner_and_refuses_agents() {
    use crate::{
        app::DaemonApp,
        config::DaemonConfig,
        local::{KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse},
        runtime::{
            command::{KernelCaller, KernelCallerKind, KernelCommand, KernelCommandSource},
            router::CommandRouter,
        },
    };
    let root = std::env::temp_dir().join(format!("cv-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    let _scratch = Scratch(root.clone());
    let mut config = DaemonConfig::for_tests().with_session_history_root(root.join("history"));
    config.user_config_path = root.join("config.toml");
    let socket = crate::test_support::TestSocketDirectory::new();
    config.local_socket_path = socket.path().join("kernel.sock");
    config.user_config.state.path = Some(root.join("kernel.db").display().to_string());
    config.user_config.history.operational.path =
        Some(root.join("events.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(root.join("artifacts.db").display().to_string());
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::ProcessMemory;
    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    install(&store);
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 2);
    for (owner, class, admitted) in [
        ("alice", KernelConnectionClass::Terminal, true),
        ("bob", KernelConnectionClass::Terminal, false),
        ("alice", KernelConnectionClass::KernelAgent, false),
    ] {
        let request = LocalDaemonRequest::ClientAppView(Request::Open {
            installation_id: "installed".into(),
        });
        let command = KernelCommand::from_local_request_with_caller(
            format!("client-view-{:032x}", rand::random::<u128>()),
            KernelCommandSource::RelayClient,
            KernelCaller {
                caller_kind: KernelCallerKind::RemoteClient,
                caller_id: "client".into(),
                client_id: Some("client".into()),
                user_id: Some(owner.into()),
                connection_class: Some(class),
                ..Default::default()
            },
            None,
            None,
            &request,
        );
        let response = router.dispatch(command, request).await;
        if admitted {
            assert!(
                matches!(
                    response,
                    Ok(LocalDaemonResponse::ClientAppView(Response::Opened(_)))
                ),
                "{response:?}"
            );
        } else {
            assert!(
                !matches!(response, Ok(LocalDaemonResponse::ClientAppView(_))),
                "{response:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_dev_install_of_a_room_opens_in_the_window_like_an_installed_app() {
    let (scratch, store) = setup();
    rusqlite::Connection::open(scratch.0.join("kernel.db"))
        .unwrap()
        .execute(
            "UPDATE app_installations SET channel='dev', dev_room_id='room-1' WHERE installation_id='installed'",
            [],
        )
        .unwrap();
    let views = ClientAppViews::default();
    let vault_cfg = test_vault_config();
    let view = open(&views, &store);
    assert!(matches!(
        views.handle(&store, &vault_cfg, "alice", read(&view.view_id, 0, 1)),
        Ok(Response::Chunk { .. })
    ));
    // The installation is still its owner's alone.
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "bob",
            Request::Open {
                installation_id: "installed".into()
            }
        ),
        Err(Error::NotFound | Error::Conflict)
    ));
}

struct CapabilityIsolationEnvGuard {
    prev_iso: Option<std::ffi::OsString>,
    prev_volatile: Option<std::ffi::OsString>,
}

impl CapabilityIsolationEnvGuard {
    fn set(path: &std::path::Path) -> Self {
        let prev_iso = std::env::var_os("CHARIOX_CAPABILITY_ISOLATION_ROOT");
        let prev_volatile = std::env::var_os("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT");
        std::env::set_var("CHARIOX_CAPABILITY_ISOLATION_ROOT", path);
        std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");
        Self {
            prev_iso,
            prev_volatile,
        }
    }
}

impl Drop for CapabilityIsolationEnvGuard {
    fn drop(&mut self) {
        match &self.prev_iso {
            Some(prev) => std::env::set_var("CHARIOX_CAPABILITY_ISOLATION_ROOT", prev),
            None => std::env::remove_var("CHARIOX_CAPABILITY_ISOLATION_ROOT"),
        }
        match &self.prev_volatile {
            Some(prev) => std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", prev),
            None => std::env::remove_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT"),
        }
    }
}

fn seed_test_vault_credential(vault_cfg: &UserCredentialVaultConfig, id: &str, secret_value: &str) {
    let registry = CharioxCredentialRegistry::user().unwrap();
    let service = RuntimeSecretService::with_vault_config(Vec::new(), vault_cfg).unwrap();
    service
        .upsert_vault_backed_credential_with_secret(
            &registry,
            crate::config::UserCredentialConfig {
                id: id.into(),
                description: None,
                source: UserCredentialSourceConfig::Vault { key: id.into() },
                allowed_hosts: vec!["127.0.0.1:8123".into()],
                allowed_uses: vec![crate::config::UserCredentialUse::Browser],
                injection: crate::config::UserCredentialInjectionConfig::Browser,
                metadata: None,
            },
            secret_value,
            true,
        )
        .unwrap();
}

#[tokio::test]
async fn client_app_view_vault_register_fill_and_invalidation_through_router_and_app_control() {
    use crate::{
        app::DaemonApp,
        config::DaemonConfig,
        local::{
            ClientAppViewVaultFieldKind, KernelConnectionClass, LocalDaemonRequest,
            LocalDaemonResponse,
        },
        runtime::{
            client_app_view_vault::VAULT_MASK_PLACEHOLDER,
            command::{KernelCaller, KernelCallerKind, KernelCommand, KernelCommandSource},
            router::CommandRouter,
        },
        session::DEFAULT_LOCAL_USER_ID,
    };

    let _env_lock = crate::env_lock::lock();
    let root = std::env::temp_dir().join(format!("cv-vault-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    let _scratch = Scratch(root.clone());
    let _iso = CapabilityIsolationEnvGuard::set(&root);

    let mut config = DaemonConfig::for_tests().with_session_history_root(root.join("history"));
    config.user_config_path = root.join("config.toml");
    let socket = crate::test_support::TestSocketDirectory::new();
    config.local_socket_path = socket.path().join("kernel.sock");
    config.user_config.state.path = Some(root.join("kernel.db").display().to_string());
    config.user_config.history.operational.path =
        Some(root.join("events.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(root.join("artifacts.db").display().to_string());
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::ProcessMemory;
    let vault_cfg = config.user_config.credential_vault.clone();

    seed_test_vault_credential(&vault_cfg, "desktop-vault-pin", "4829");
    seed_test_vault_credential(
        &vault_cfg,
        "desktop-vault-pass",
        "desktop-vault-live-secret",
    );

    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    let app_control = app.app_control_service();
    install_for(&store, DEFAULT_LOCAL_USER_ID, "installed");
    install_for(&store, "bob", "bob-installed");
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 2);

    let dispatch_local =
        |owner: &str, class: KernelConnectionClass, request: LocalDaemonRequest| {
            let router = router.clone();
            let owner = owner.to_owned();
            async move {
                let command = KernelCommand::from_local_request_with_caller(
                    format!("client-view-vault-{:032x}", rand::random::<u128>()),
                    KernelCommandSource::RelayClient,
                    KernelCaller {
                        caller_kind: KernelCallerKind::RemoteClient,
                        caller_id: "client".into(),
                        client_id: Some("client".into()),
                        user_id: Some(owner),
                        connection_class: Some(class),
                        ..Default::default()
                    },
                    None,
                    None,
                    &request,
                );
                router.dispatch(command, request).await
            }
        };
    let dispatch = |owner: &str, class: KernelConnectionClass, req: Request| {
        dispatch_local(owner, class, LocalDaemonRequest::ClientAppView(req))
    };

    // 1. Owner opens BOTH a persistent native UserAppView (`user-app-*`) AND a 60-second
    // ClientAppView asset-delivery lease (`client-app-*`).
    let Ok(LocalDaemonResponse::UserAppViewOpened {
        view: user_view, ..
    }) = dispatch_local(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        LocalDaemonRequest::OpenUserAppView(crate::local::OpenUserAppViewRequest {
            installation_id: "installed".into(),
            host: Some(crate::local::UserAppViewHost::ClientNative),
        }),
    )
    .await
    else {
        panic!("owner opened persistent native UserAppView");
    };
    assert!(user_view.view_id.starts_with("user-app-"));

    let Ok(LocalDaemonResponse::ClientAppView(Response::Opened(delivery))) = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::Open {
            installation_id: "installed".into(),
        },
    )
    .await
    else {
        panic!("owner opened client asset delivery");
    };
    assert!(delivery.view_id.starts_with("client-app-"));

    // Ephemeral asset-delivery ID (`client-app-*`) must be rejected for Vault field registration.
    assert!(matches!(
        app_control
            .client_view_request(
                DEFAULT_LOCAL_USER_ID,
                Request::RegisterVaultField {
                    view_id: delivery.view_id.clone(),
                    field_name: "pin".into(),
                    field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
                },
            )
            .await,
        Err(Error::NotFound)
    ));

    // Register Vault fields against the persistent Desktop UserAppView (`user-app-*`).
    let Ok(LocalDaemonResponse::ClientAppView(Response::VaultFieldRegistered {
        field_handle: pin_handle,
        ..
    })) = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::RegisterVaultField {
            view_id: user_view.view_id.clone(),
            field_name: "pin".into(),
            field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
        },
    )
    .await
    else {
        panic!("registered pin field handle");
    };
    let Ok(LocalDaemonResponse::ClientAppView(Response::VaultFieldRegistered {
        field_handle: pass_handle,
        ..
    })) = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::RegisterVaultField {
            view_id: user_view.view_id.clone(),
            field_name: "password".into(),
            field_kind: ClientAppViewVaultFieldKind::Password,
        },
    )
    .await
    else {
        panic!("registered password field handle");
    };

    // 2. Agents are strictly refused on both RegisterVaultField and FillVaultField.
    let agent_reg = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::KernelAgent,
        Request::RegisterVaultField {
            view_id: user_view.view_id.clone(),
            field_name: "pin".into(),
            field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
        },
    )
    .await;
    assert!(!matches!(
        agent_reg,
        Ok(LocalDaemonResponse::ClientAppView(_))
    ));
    let agent_fill = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::KernelAgent,
        Request::FillVaultField {
            view_id: user_view.view_id.clone(),
            field_handle: pin_handle.clone(),
            vault_credential_id: "desktop-vault-pin".into(),
            filling_agent_id: Some("agent-helper".into()),
        },
    )
    .await;
    assert!(!matches!(
        agent_fill,
        Ok(LocalDaemonResponse::ClientAppView(_))
    ));

    // 3. A collaborator terminal (`"bob"`) with his own UserAppView still cannot read the owner's Vault.
    let Ok(LocalDaemonResponse::UserAppViewOpened { view: bob_view, .. }) = dispatch_local(
        "bob",
        KernelConnectionClass::Terminal,
        LocalDaemonRequest::OpenUserAppView(crate::local::OpenUserAppViewRequest {
            installation_id: "bob-installed".into(),
            host: Some(crate::local::UserAppViewHost::ClientNative),
        }),
    )
    .await
    else {
        panic!("bob opened own UserAppView");
    };
    let Ok(LocalDaemonResponse::ClientAppView(Response::VaultFieldRegistered {
        field_handle: bob_handle,
        ..
    })) = dispatch(
        "bob",
        KernelConnectionClass::Terminal,
        Request::RegisterVaultField {
            view_id: bob_view.view_id.clone(),
            field_name: "pin".into(),
            field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
        },
    )
    .await
    else {
        panic!("bob registered own field");
    };
    let bob_fill = dispatch(
        "bob",
        KernelConnectionClass::Terminal,
        Request::FillVaultField {
            view_id: bob_view.view_id.clone(),
            field_handle: bob_handle,
            vault_credential_id: "desktop-vault-pin".into(),
            filling_agent_id: None,
        },
    )
    .await;
    assert!(
        !matches!(bob_fill, Ok(LocalDaemonResponse::ClientAppView(_))),
        "collaborator must be refused Vault fill: {bob_fill:?}"
    );

    // 4. Owner fills PIN before closing the 60s asset delivery, then closes the asset delivery
    // and proves both masking AND a second FillVaultField still succeed on the live UserAppView.
    let pin_resp = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::FillVaultField {
            view_id: user_view.view_id.clone(),
            field_handle: pin_handle.clone(),
            vault_credential_id: "desktop-vault-pin".into(),
            filling_agent_id: Some("agent-helper".into()),
        },
    )
    .await
    .unwrap();
    assert!(!format!("{pin_resp:?}").contains("4829"));
    let LocalDaemonResponse::ClientAppView(Response::VaultFieldFilled {
        secret_value: pin_secret,
        claimed_agent_input,
        filling_agent_id,
        ..
    }) = pin_resp
    else {
        panic!("expected VaultFieldFilled");
    };
    assert_eq!(pin_secret.expose_secret(), "4829");
    assert!(claimed_agent_input);
    assert_eq!(filling_agent_id.as_deref(), Some("agent-helper"));

    // Close the 60-second asset-delivery lease (`client-app-*`).
    let Ok(LocalDaemonResponse::ClientAppView(Response::Closed { .. })) = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::Close {
            view_id: delivery.view_id.clone(),
        },
    )
    .await
    else {
        panic!("closed asset delivery");
    };

    // Second FillVaultField on the still-open UserAppView MUST still succeed after asset delivery closes.
    let pass_resp = dispatch(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        Request::FillVaultField {
            view_id: user_view.view_id.clone(),
            field_handle: pass_handle.clone(),
            vault_credential_id: "desktop-vault-pass".into(),
            filling_agent_id: Some("agent-helper".into()),
        },
    )
    .await
    .unwrap();
    assert!(!format!("{pass_resp:?}").contains("desktop-vault-live-secret"));
    let LocalDaemonResponse::ClientAppView(Response::VaultFieldFilled {
        secret_value: pass_secret,
        ..
    }) = pass_resp
    else {
        panic!("expected VaultFieldFilled");
    };
    assert_eq!(pass_secret.expose_secret(), "desktop-vault-live-secret");

    // 5. View-scoped attribution and model-observation masking are keyed by `user_view.view_id`.
    let vault_registry = app_control.client_view_vault();
    let attr = vault_registry
        .attribution_for_handle(&pin_handle)
        .expect("filling-agent attribution recorded");
    assert!(attr.claimed_agent_input);
    assert_eq!(attr.filling_agent_id.as_deref(), Some("agent-helper"));

    let mask_scope = crate::runtime::client_app_view_vault::VaultMaskScopeKey {
        owner_id: DEFAULT_LOCAL_USER_ID.into(),
        installation_id: "installed".into(),
        view_id: user_view.view_id.clone(),
    };
    let mut payload = serde_json::json!({
        "pin": "PIN4829",
        "order_id": "4829",
        "detail": "Invalid desktop-vault-live-secret",
    });
    vault_registry.mask_json_for_model(&mask_scope, &mut payload);
    assert_eq!(payload["pin"], format!("PIN{VAULT_MASK_PLACEHOLDER}"));
    assert_eq!(payload["order_id"], "4829");
    assert_eq!(
        payload["detail"],
        format!("Invalid {VAULT_MASK_PLACEHOLDER}")
    );
    assert_eq!(
        vault_registry
            .mask_vault_values_for_model(&mask_scope, "Invalid value: desktop-vault-live-secret",),
        format!("Invalid value: {VAULT_MASK_PLACEHOLDER}")
    );

    // 6. Closing the persistent UserAppView (`CloseUserAppView`) immediately clears Vault handles,
    // attributions, and masking records.
    let Ok(LocalDaemonResponse::UserAppViewClosed { .. }) = dispatch_local(
        DEFAULT_LOCAL_USER_ID,
        KernelConnectionClass::Terminal,
        LocalDaemonRequest::CloseUserAppView(crate::local::UserAppViewRequest {
            view_id: user_view.view_id.clone(),
        }),
    )
    .await
    else {
        panic!("closed UserAppView");
    };
    assert!(vault_registry.attribution_for_handle(&pin_handle).is_none());
    assert_eq!(
        vault_registry
            .mask_vault_values_for_model(&mask_scope, "Invalid value: desktop-vault-live-secret",),
        "Invalid value: desktop-vault-live-secret"
    );
    assert!(matches!(
        app_control
            .client_view_request(
                DEFAULT_LOCAL_USER_ID,
                Request::FillVaultField {
                    view_id: user_view.view_id,
                    field_handle: pin_handle,
                    vault_credential_id: "desktop-vault-pin".into(),
                    filling_agent_id: None,
                },
            )
            .await,
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn client_app_view_vault_storage_error_preserves_open_views_and_installation_masking() {
    use crate::local::ClientAppViewVaultFieldKind;
    use crate::runtime::client_app_view_vault::{
        OwnerVaultFillRequest, VaultMaskScopeKey, VAULT_MASK_PLACEHOLDER,
    };

    let (_scratch, store) = setup();
    let vault_cfg = test_vault_config();
    let views = ClientAppViews::default();
    let generation = store
        .check_owned_app_binding("alice", "installed")
        .unwrap()
        .generation;
    let binding = AppViewBinding {
        owner: "alice".into(),
        installation: "installed".into(),
        generation,
        panel: Default::default(),
        logical_tab: None,
    };
    let view_a = views
        .user_views
        .open("alice", binding.clone(), "desktop")
        .unwrap();
    let view_b = views
        .user_views
        .open("alice", binding.clone(), "desktop")
        .unwrap();
    views
        .views
        .register(&view_a.view_id, &view_a.view_id, binding.clone());
    views
        .views
        .register(&view_b.view_id, &view_b.view_id, binding.clone());
    views
        .user_views
        .lease("alice", &view_a.view_id, tokio::time::Instant::now());
    views
        .user_views
        .lease("alice", &view_b.view_id, tokio::time::Instant::now());
    let tracked_a = views
        .views
        .track_call(&view_a.view_id, &view_a.view_id, None);

    let Response::VaultFieldRegistered {
        field_handle: pin_handle_a,
        ..
    } = views
        .handle(
            &store,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_a.view_id.clone(),
                field_name: "pin".into(),
                field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
            },
        )
        .unwrap()
    else {
        panic!("registered pin handle on view A");
    };
    let Response::VaultFieldRegistered {
        field_handle: pin_handle_b,
        ..
    } = views
        .handle(
            &store,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_b.view_id.clone(),
                field_name: "pin".into(),
                field_kind: ClientAppViewVaultFieldKind::PaymentSecret,
            },
        )
        .unwrap()
    else {
        panic!("registered pin handle on view B");
    };
    let Response::VaultFieldRegistered {
        field_handle: pass_handle_b,
        ..
    } = views
        .handle(
            &store,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_b.view_id.clone(),
                field_name: "password".into(),
                field_kind: ClientAppViewVaultFieldKind::Password,
            },
        )
        .unwrap()
    else {
        panic!("registered password handle on view B");
    };

    views
        .vault
        .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
            owner_id: "alice",
            field_handle: &pin_handle_b,
            vault_credential_id: "vault-pin",
            resolved_secret_value: "4829",
            filling_agent_id: Some("agent-b"),
        })
        .unwrap();
    views
        .vault
        .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
            owner_id: "alice",
            field_handle: &pass_handle_b,
            vault_credential_id: "vault-pass",
            resolved_secret_value: "storage-vault-secret-99",
            filling_agent_id: Some("agent-b"),
        })
        .unwrap();

    let scope_b = AppViewVaultScope {
        owner_id: "alice".into(),
        installation_id: "installed".into(),
        view_id: view_b.view_id.clone(),
        generation,
    };
    let mask_scope_b = VaultMaskScopeKey {
        owner_id: "alice".into(),
        installation_id: "installed".into(),
        view_id: view_b.view_id.clone(),
    };
    let assert_view_b_intact = || {
        assert!(views.user_views.get("alice", &view_a.view_id).is_some());
        assert!(views.user_views.get("alice", &view_b.view_id).is_some());
        assert!(!tracked_a.is_cancelled());
        assert!(views
            .vault
            .validate_handle_for_scope(&scope_b, &pin_handle_b)
            .is_ok());
        assert!(views.vault.attribution_for_handle(&pin_handle_b).is_some());
        let mut payload = serde_json::json!({
            "pin": "PIN4829",
            "order_id": "4829",
            "detail": "Invalid storage-vault-secret-99",
        });
        views.vault.mask_json_for_model(&mask_scope_b, &mut payload);
        assert_eq!(payload["pin"], format!("PIN{VAULT_MASK_PLACEHOLDER}"));
        assert_eq!(payload["order_id"], "4829");
        assert_eq!(
            payload["detail"],
            format!("Invalid {VAULT_MASK_PLACEHOLDER}")
        );
    };

    // Fence the durable writer so `check_owned_app_binding` fails with `AppBindingError::Storage`.
    store.fence_writer().unwrap();
    assert!(matches!(
        store.check_owned_app_binding("alice", "installed"),
        Err(AppBindingError::Storage(_))
    ));

    // RegisterVaultField on view A returns StorageUnavailable and preserves both views and masking.
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_a.view_id.clone(),
                field_name: "code".into(),
                field_kind: ClientAppViewVaultFieldKind::Password,
            },
        ),
        Err(Error::StorageUnavailable)
    ));
    assert_view_b_intact();

    // FillVaultField on view A also returns StorageUnavailable and preserves both views and masking.
    assert!(matches!(
        views.handle(
            &store,
            &vault_cfg,
            "alice",
            Request::FillVaultField {
                view_id: view_a.view_id.clone(),
                field_handle: pin_handle_a,
                vault_credential_id: "vault-pin".into(),
                filling_agent_id: None,
            },
        ),
        Err(Error::StorageUnavailable)
    ));
    assert_view_b_intact();

    // Contrast: a genuine binding refusal (publisher revocation) closes view A, cancels its
    // tracked call, and clears installation Vault handles and masking.
    let (_scratch2, store2) = setup();
    let views2 = ClientAppViews::default();
    let view_a2 = views2
        .user_views
        .open("alice", binding.clone(), "desktop")
        .unwrap();
    let view_b2 = views2
        .user_views
        .open("alice", binding.clone(), "desktop")
        .unwrap();
    views2
        .views
        .register(&view_a2.view_id, &view_a2.view_id, binding.clone());
    views2
        .user_views
        .lease("alice", &view_a2.view_id, tokio::time::Instant::now());
    views2
        .user_views
        .lease("alice", &view_b2.view_id, tokio::time::Instant::now());
    let tracked_a2 = views2
        .views
        .track_call(&view_a2.view_id, &view_a2.view_id, None);
    let Response::VaultFieldRegistered {
        field_handle: handle_b2,
        ..
    } = views2
        .handle(
            &store2,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_b2.view_id.clone(),
                field_name: "password".into(),
                field_kind: ClientAppViewVaultFieldKind::Password,
            },
        )
        .unwrap()
    else {
        panic!("registered handle on view B2");
    };
    views2
        .vault
        .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
            owner_id: "alice",
            field_handle: &handle_b2,
            vault_credential_id: "vault-pass",
            resolved_secret_value: "storage-vault-secret-99",
            filling_agent_id: None,
        })
        .unwrap();
    store2
        .mutate_app_publisher(
            "alice",
            AppPublisherMutation::Revoke {
                publisher_id: "com.example".into(),
                key_id: "developer-1".into(),
                expected_revision: 1,
                decision: decision("revoke"),
                now_ms: 9,
            },
        )
        .unwrap();
    assert!(matches!(
        views2.handle(
            &store2,
            &vault_cfg,
            "alice",
            Request::RegisterVaultField {
                view_id: view_a2.view_id.clone(),
                field_name: "code".into(),
                field_kind: ClientAppViewVaultFieldKind::Password,
            },
        ),
        Err(Error::Conflict)
    ));
    assert!(views2.user_views.get("alice", &view_a2.view_id).is_none());
    assert!(tracked_a2.is_cancelled());
    let scope_b2 = AppViewVaultScope {
        owner_id: "alice".into(),
        installation_id: "installed".into(),
        view_id: view_b2.view_id.clone(),
        generation,
    };
    assert!(views2
        .vault
        .validate_handle_for_scope(&scope_b2, &handle_b2)
        .is_err());
    let mask_scope_b2 = VaultMaskScopeKey {
        owner_id: "alice".into(),
        installation_id: "installed".into(),
        view_id: view_b2.view_id.clone(),
    };
    assert_eq!(
        views2
            .vault
            .mask_vault_values_for_model(&mask_scope_b2, "Invalid storage-vault-secret-99"),
        "Invalid storage-vault-secret-99"
    );
}
