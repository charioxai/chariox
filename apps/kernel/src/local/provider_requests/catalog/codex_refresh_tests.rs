//! MP-08 / MP-10 / MP-11: native utility lifetime regression; synthetic RPCs only.
use super::*;
use crate::config::DaemonConfig;
use crate::local::api::GetProviderAuthStatusRequest;
use crate::local::api::GetProviderCatalogRequest;
use crate::local::api::LocalDaemonResponse;
use crate::provider::CodexClient;
use crate::provider::OpenCodeProviderCatalog;
use crate::provider::OpenCodeProviderInfo;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

const CHILD: &str =
    "local::provider_requests::catalog::codex_refresh_tests::account_endpoint_child";

#[test]
#[ignore = "explicitly executed by automatic_refresh_keeps_pending_login_server"]
fn account_endpoint_child() {
    let endpoint = std::env::var("CTXFIX_ACCOUNT_LISTEN").unwrap();
    let listener = std::net::TcpListener::bind(endpoint.trim_start_matches("ws://")).unwrap();
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::var("CTXFIX_ACCOUNT_LOG").unwrap())
        .unwrap();
    writeln!(log, "{}", std::process::id()).unwrap();
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        std::thread::spawn(move || {
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut header = [0; 64];
            if stream
                .peek(&mut header)
                .is_ok_and(|n| header[..n].starts_with(b"GET /readyz "))
            {
                let _ = stream.read(&mut header);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                return;
            }
            let Ok(mut socket) = tokio_tungstenite::tungstenite::accept(stream) else {
                return;
            };
            while let Ok(message) = socket.read() {
                let Ok(text) = message.to_text() else {
                    continue;
                };
                let Ok(request) = serde_json::from_str::<serde_json::Value>(text) else {
                    continue;
                };
                let Some(id) = request.get("id") else {
                    continue;
                };
                let result = match request["method"].as_str() {
                    Some("model/list") => {
                        let models: Vec<serde_json::Value> = std::env::var("CTXFIX_ACCOUNT_MODELS")
                            .ok()
                            .filter(|raw| !raw.trim().is_empty())
                            .map(|raw| {
                                raw.split(',')
                                    .map(str::trim)
                                    .filter(|id| !id.is_empty())
                                    .enumerate()
                                    .map(|(index, id)| {
                                        serde_json::json!({
                                            "id": id,
                                            "model": id,
                                            "isDefault": index == 0,
                                            "supportedReasoningEfforts": [{"reasoningEffort": "high"}]
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_else(|| {
                                vec![serde_json::json!({
                                    "id": "gpt-5.6",
                                    "model": "gpt-5.6",
                                    "isDefault": true,
                                    "supportedReasoningEfforts": [{"reasoningEffort": "high"}]
                                })]
                            });
                        serde_json::json!({ "data": models })
                    }
                    Some("account/read") => {
                        // The running app server must see device sign-in write new state.
                        let authenticated = std::env::var_os("CODEX_HOME")
                            .and_then(|home| {
                                std::fs::read_to_string(PathBuf::from(home).join("auth.json")).ok()
                            })
                            .is_some_and(|auth| auth.contains("synthetic-accepted-login"));
                        if authenticated {
                            serde_json::json!({"account":{"email":"accepted@example.invalid"},"requiresOpenaiAuth":true})
                        } else {
                            serde_json::json!({"account":null,"requiresOpenaiAuth":true})
                        }
                    }
                    Some("account/login/start") => {
                        serde_json::json!({"type":"chatgptDeviceCode","loginId":"synthetic-pending","verificationUrl":"https://example.invalid/device","userCode":"SYNTHETIC"})
                    }
                    _ => serde_json::json!({}),
                };
                if socket
                    .send(tokio_tungstenite::tungstenite::Message::Text(
                        serde_json::json!({"id":id,"result":result})
                            .to_string()
                            .into(),
                    ))
                    .is_err()
                {
                    break;
                }
                if request["method"] == "account/login/start" {
                    if let Some(approval) = std::env::var_os("CTXFIX_ACCOUNT_LOGIN_COMPLETE") {
                        let _ = socket.send(tokio_tungstenite::tungstenite::Message::Text(
                            serde_json::json!({"method":"account/login/completed", "params":{
                                "loginId":"another-attempt", "success":true
                            }})
                            .to_string()
                            .into(),
                        ));
                        while !PathBuf::from(&approval).exists() {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        std::fs::write(
                            PathBuf::from(std::env::var_os("CODEX_HOME").unwrap())
                                .join("auth.json"),
                            r#"{"tokens":{"access_token":"synthetic-accepted-login-new-device"}}"#,
                        )
                        .unwrap();
                        let _ = socket.send(tokio_tungstenite::tungstenite::Message::Text(
                            serde_json::json!({"method":"account/login/completed", "params":{
                                "loginId":"synthetic-pending", "success":true
                            }})
                            .to_string()
                            .into(),
                        ));
                    }
                }
            }
        });
    }
}

#[test]
fn automatic_refresh_keeps_pending_login_server() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let root = std::env::temp_dir().join(format!(
        "chariox-account-refresh-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::env::set_var("CHARIOX_HOME", root.join("state"));
    std::env::set_var("HOME", root.join("home"));
    let registry =
        crate::account_profile::ProviderAccountProfileRegistry::open(root.join("profiles.json"))
            .unwrap();
    registry
        .migrate_effective_defaults("local", &root.join("home"))
        .unwrap();
    let profile = registry
        .create_managed("local", "codex", "pending")
        .unwrap();
    struct Cleanup(PathBuf, String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            crate::provider::invalidate_codex_account_endpoint("local", &self.1);
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone(), profile.profile_id.clone());
    let log = root.join("launches");
    let executable = root.join("codex");
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    std::fs::write(&executable, format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo fixture; exit; fi\nwhile [ \"$#\" -gt 0 ]; do if [ \"$1\" = --listen ]; then shift; export CTXFIX_ACCOUNT_LISTEN=\"$1\"; break; fi; shift; done\nexport CTXFIX_ACCOUNT_LOG={}\nexec {} --exact {} --ignored --nocapture\n",
        quote(log.to_str().unwrap()), quote(std::env::current_exe().unwrap().to_str().unwrap()), quote(CHILD)
    )).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("CHARIOX_CODEX_BIN", executable);
    let environment = registry
        .resolve_environment("local", "codex", &profile.profile_id)
        .unwrap();
    let endpoint =
        crate::provider::ensure_codex_account_endpoint("local", &profile.profile_id, environment)
            .unwrap();
    let helper = crate::provider::retain_codex_account_login("local", &profile.profile_id).unwrap();
    let login = CodexClient::new("provider-login-fixture", endpoint)
        .unwrap()
        .start_device_login(&profile.profile_id, helper)
        .unwrap();
    assert_eq!(login.start.login_kind, "chatgptDeviceCode");
    let original = std::fs::read_to_string(&log).unwrap();
    let config = DaemonConfig::for_tests();
    for _ in 0..2 {
        let observed = refresh_provider_account_profile_with_config(
            &registry,
            "local",
            "codex",
            &profile.profile_id,
            &config,
        )
        .unwrap();
        assert_eq!(
            observed.auth_state,
            crate::account_profile::ProviderAccountAuthState::NotConfigured
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            original,
            "automatic login observation must preserve the server holding the device challenge"
        );
    }
    refresh_provider_account_profile_explicitly(
        &registry,
        "local",
        "codex",
        &profile.profile_id,
        &config,
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(&log).unwrap().lines().count(),
        2,
        "explicit refresh must still reload the scoped native utility after external login/import"
    );

    // A linked home can retain credential bytes after the provider stops
    // accepting its login. Status must explain recovery instead of erasing it.
    let linked_home = root.join("linked-codex");
    std::fs::create_dir_all(&linked_home).unwrap();
    std::fs::set_permissions(&linked_home, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        linked_home.join("auth.json"),
        r#"{"tokens":{"access_token":"synthetic-rejected-login"}}"#,
    )
    .unwrap();
    let linked = registry
        .link_existing("local", "codex", "linked", &linked_home)
        .unwrap();
    let _linked_cleanup = Cleanup(root.join("unused"), linked.profile_id.clone());
    for restart in [false, true] {
        if restart {
            crate::provider::invalidate_codex_account_endpoint("local", &linked.profile_id);
        }
        let reopened = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("profiles.json"),
        )
        .unwrap();
        let response = provider_auth_status_response(
            &reopened,
            "local",
            GetProviderAuthStatusRequest {
                provider: "codex".into(),
                account_profile: linked.profile_id.clone(),
            },
            &config,
        )
        .unwrap();
        let LocalDaemonResponse::ProviderAuthStatus { status } = response else {
            panic!("expected auth status")
        };
        assert_eq!(
            status.auth_state, "error",
            "a retained login needs an actionable failure"
        );
        assert!(status.login_hint.unwrap().contains("sign in"));
        let saved =
            serde_json::to_value(reopened.get("local", "codex", &linked.profile_id).unwrap())
                .unwrap();
        assert_eq!(saved["auth_state"], "error");
        assert!(saved["auth_error"].as_str().unwrap().contains("sign in"));
    }
    std::fs::write(
        linked_home.join("auth.json"),
        r#"{"tokens":{"access_token":"synthetic-accepted-login"}}"#,
    )
    .unwrap();
    let response = provider_auth_status_response(
        &registry,
        "local",
        GetProviderAuthStatusRequest {
            provider: "codex".into(),
            account_profile: linked.profile_id.clone(),
        },
        &config,
    )
    .unwrap();
    let LocalDaemonResponse::ProviderAuthStatus { status } = response else {
        panic!("expected auth status")
    };
    assert_eq!(
        status.auth_state, "authenticated",
        "external credential changes must retire the stale cache"
    );
    let saved =
        serde_json::to_value(registry.get("local", "codex", &linked.profile_id).unwrap()).unwrap();
    assert!(
        saved.get("auth_error").is_none(),
        "successful validation clears the failure"
    );
    let binding = crate::provider_account_copy::ProviderAccountCopyBinding {
        operation_id: "cache-alias".into(),
        provider: "codex".into(),
        source_profile_id: linked.profile_id.clone(),
        source_kernel_id: "local-kernel".into(),
        target_kernel_id: "local-kernel".into(),
        source_key_thumbprint: "a".repeat(64),
        target_key_thumbprint: "a".repeat(64),
        replace: false,
    };
    let receipt = registry.install_account_link("local", &binding).unwrap();
    let _alias_cleanup = Cleanup(root.join("unused-alias"), receipt.account_profile.clone());
    let launches = std::fs::read_to_string(&log).unwrap().lines().count();
    for account_profile in [&receipt.account_profile, &linked.profile_id] {
        provider_auth_status_response(
            &registry,
            "local",
            GetProviderAuthStatusRequest {
                provider: "codex".into(),
                account_profile: account_profile.clone(),
            },
            &config,
        )
        .unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&log).unwrap().lines().count(),
        launches,
        "two linked profiles reuse one app-server for the same native credential"
    );
    std::fs::write(
        linked_home.join("auth.json"),
        r#"{"tokens":{"access_token":"synthetic-accepted-login-rotated"}}"#,
    )
    .unwrap();
    for account_profile in [&linked.profile_id, &receipt.account_profile] {
        let response = provider_auth_status_response(
            &registry,
            "local",
            GetProviderAuthStatusRequest {
                provider: "codex".into(),
                account_profile: account_profile.clone(),
            },
            &config,
        )
        .unwrap();
        assert!(
            matches!(response, LocalDaemonResponse::ProviderAuthStatus { status } if status.auth_state == "authenticated")
        );
    }
    assert_eq!(
        std::fs::read_to_string(&log).unwrap().lines().count(),
        launches + 1,
        "rotation retires the shared cached helper once, not once per linked profile"
    );
    registry
        .mark_logged_out("local", "codex", &receipt.account_profile)
        .unwrap();
    for account_profile in [&linked.profile_id, &receipt.account_profile] {
        let profile = registry.get("local", "codex", account_profile).unwrap();
        assert_eq!(
            profile.auth_state,
            crate::account_profile::ProviderAccountAuthState::NotConfigured
        );
        assert!(serde_json::to_value(profile)
            .unwrap()
            .get("auth_error")
            .is_none());
    }
}

#[test]
fn codex_cli_upgrade_restarts_catalog_endpoint_and_updates_models_without_restart() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let root = crate::test_support::TestTempDir::new("codex-cli-upgrade");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
        root.path().join("profiles.json"),
    )
    .unwrap();
    registry
        .migrate_effective_defaults("local", &root.path().join("home"))
        .unwrap();
    let profile = registry
        .create_managed("local", "codex", "upgraded")
        .unwrap();
    struct EndpointCleanup(String);
    impl Drop for EndpointCleanup {
        fn drop(&mut self) {
            crate::provider::invalidate_codex_account_endpoint("local", &self.0);
        }
    }
    let _endpoint_cleanup = EndpointCleanup(profile.profile_id.clone());

    let codex_home = root
        .path()
        .join("state")
        .join("provider-accounts")
        .join("local")
        .join("codex")
        .join(&profile.profile_id);
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(
        codex_home.join("auth.json"),
        r#"{"tokens":{"access_token":"synthetic-accepted-login-stable"}}"#,
    )
    .unwrap();

    let log = root.path().join("launches");
    let executable = root.path().join("codex");
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let write_codex_wrapper = |models: &str, version: &str| {
        std::fs::write(
            &executable,
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo {version}; exit; fi\nwhile [ \"$#\" -gt 0 ]; do if [ \"$1\" = --listen ]; then shift; export CTXFIX_ACCOUNT_LISTEN=\"$1\"; break; fi; shift; done\nexport CTXFIX_ACCOUNT_LOG={}\nexport CTXFIX_ACCOUNT_MODELS={}\nexec {} --exact {} --ignored --nocapture\n",
                quote(log.to_str().unwrap()),
                quote(models),
                quote(std::env::current_exe().unwrap().to_str().unwrap()),
                quote(CHILD),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    };

    write_codex_wrapper("gpt-6-luna", "0.170.0");
    std::env::set_var("CHARIOX_CODEX_BIN", &executable);

    let config =
        crate::runtime::projection::DaemonConfigProjectionStore::new(DaemonConfig::for_tests());
    let projection = crate::runtime::projection::ProviderCatalogProjectionStore::default();
    let request = GetProviderCatalogRequest {
        provider: Some("codex".into()),
        account_profiles: BTreeMap::from([("codex".into(), profile.profile_id.clone())]),
        ..Default::default()
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // 1. Initial catalog read spawns v0.170 app-server and caches only gpt-6-luna.
    let LocalDaemonResponse::ProviderCatalog { catalog: before } = rt
        .block_on(
            crate::runtime::provider_catalog_control::execute_get_provider_catalog_request(
                &projection,
                &config,
                &registry,
                "local",
                request.clone(),
            ),
        )
        .unwrap()
    else {
        panic!("expected ProviderCatalog");
    };
    let codex_before = before.all.iter().find(|p| p.id == "codex").unwrap();
    assert!(codex_before.models.contains_key("gpt-6-luna"));
    assert!(!codex_before.models.contains_key("gpt-6.3-astra"));
    let launches_before: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(launches_before.len(), 1);

    // 2. Upgrade the codex binary on disk without touching auth.json or restarting the kernel.
    write_codex_wrapper("gpt-6-luna,gpt-6.3-astra", "0.177.3");

    // 3. Immediate catalog read (well within the 5s cache TTL) must bust the cache,
    // restart the long-lived app-server, and return the newly added model.
    let LocalDaemonResponse::ProviderCatalog { catalog: after } = rt
        .block_on(
            crate::runtime::provider_catalog_control::execute_get_provider_catalog_request(
                &projection,
                &config,
                &registry,
                "local",
                request,
            ),
        )
        .unwrap()
    else {
        panic!("expected ProviderCatalog");
    };
    let codex_after = after.all.iter().find(|p| p.id == "codex").unwrap();
    assert!(
        codex_after.models.contains_key("gpt-6.3-astra"),
        "upgraded codex CLI must expose gpt-6.3-astra without kernel restart; got: {:?}",
        codex_after.models.keys().collect::<Vec<_>>()
    );
    let launches_after: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        launches_after.len(),
        2,
        "upgraded codex CLI must restart the cached app-server helper"
    );
    assert_ne!(launches_before[0], launches_after[1]);
}

#[test]
fn update_agent_profile_refreshes_stale_catalog_and_accepts_upgraded_cli_model() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let root = crate::test_support::TestTempDir::new("codex-update-profile-upgrade");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));

    let log = root.path().join("launches");
    let executable = root.path().join("codex");
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let write_codex_wrapper = |models: &str, version: &str| {
        std::fs::write(
            &executable,
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo {version}; exit; fi\nwhile [ \"$#\" -gt 0 ]; do if [ \"$1\" = --listen ]; then shift; export CTXFIX_ACCOUNT_LISTEN=\"$1\"; break; fi; shift; done\nexport CTXFIX_ACCOUNT_LOG={}\nexport CTXFIX_ACCOUNT_MODELS={}\nexec {} --exact {} --ignored --nocapture\n",
                quote(log.to_str().unwrap()),
                quote(models),
                quote(std::env::current_exe().unwrap().to_str().unwrap()),
                quote(CHILD),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    };
    write_codex_wrapper("gpt-6-luna", "0.170.0");
    std::env::set_var("CHARIOX_CODEX_BIN", &executable);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("hist"));
        let app = std::sync::Arc::new(tokio::sync::Mutex::new(
            crate::app::DaemonApp::bootstrap(config).unwrap(),
        ));
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let registry = app.lock().await.provider_account_profile_registry();
        let profile = registry.create_managed(owner, "codex", "upgraded").unwrap();
        struct EndpointCleanup(String, String);
        impl Drop for EndpointCleanup {
            fn drop(&mut self) {
                crate::provider::invalidate_codex_account_endpoint(&self.0, &self.1);
            }
        }
        let _endpoint_cleanup = EndpointCleanup(owner.to_string(), profile.profile_id.clone());

        let codex_home = registry
            .resolve_environment(owner, "codex", &profile.profile_id)
            .unwrap()
            .get("CODEX_HOME")
            .cloned()
            .unwrap();
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::write(
            PathBuf::from(&codex_home).join("auth.json"),
            r#"{"tokens":{"access_token":"synthetic-accepted-login-stable"}}"#,
        )
        .unwrap();

        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            std::sync::Arc::clone(&app),
            4,
        );
        let dispatch = |req: crate::local::LocalDaemonRequest| {
            let router = router.clone();
            async move {
                let cmd = crate::runtime::command::KernelCommand::from_local_request(
                    "r1057-test",
                    None,
                    None,
                    &req,
                );
                router.dispatch(cmd, req).await
            }
        };
        let worktree = crate::test_support::TestWorktree::new("codex-update-profile-wt");
        let LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } = dispatch(crate::local::LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .await
        .unwrap()
        else {
            panic!("expected SessionCreated");
        };

        // 1. Select v0.170 model, populating the projection cache with only gpt-6-luna.
        let LocalDaemonResponse::AgentProfileUpdated { agent: initial, .. } =
            dispatch(crate::local::LocalDaemonRequest::UpdateAgentProfile(
                crate::local::UpdateAgentProfileRequest {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                    provider: Some("codex".into()),
                    account_profile: Some(profile.profile_id.clone()),
                    model: Some("gpt-6-luna".into()),
                    effort: None,
                    clear_effort: false,
                    service_tier: None,
                    clear_service_tier: false,
                    reason: None,
                },
            ))
            .await
            .expect("v0.170 model should resolve")
        else {
            panic!("expected AgentProfileUpdated");
        };
        assert_eq!(initial.model(), Some("gpt-6-luna"));

        // 2. Upgrade codex binary on disk to v0.177.3 adding gpt-6.3-astra.
        write_codex_wrapper("gpt-6-luna,gpt-6.3-astra", "0.177.3");

        // 3. Immediately switch agent to gpt-6.3-astra without kernel restart.
        let LocalDaemonResponse::AgentProfileUpdated { agent: updated, .. } =
            dispatch(crate::local::LocalDaemonRequest::UpdateAgentProfile(
                crate::local::UpdateAgentProfileRequest {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                    provider: None,
                    account_profile: None,
                    model: Some("gpt-6.3-astra".into()),
                    effort: None,
                    clear_effort: false,
                    service_tier: None,
                    clear_service_tier: false,
                    reason: None,
                },
            ))
            .await
            .expect("upgraded CLI model must be accepted without kernel restart")
        else {
            panic!("expected AgentProfileUpdated");
        };
        assert_eq!(updated.model(), Some("gpt-6.3-astra"));

        // 4. Stale-catalog server-side rollout fallback: seed stale catalog lacking
        // gpt-6.4-nova, invalidate generation so it is stale (not fresh), while live
        // helper offers gpt-6.4-nova (without changing binary revision).
        write_codex_wrapper("gpt-6-luna,gpt-6.3-astra,gpt-6.4-nova", "0.177.3");
        let projection = app.lock().await.provider_catalog_projection_store();
        let request = GetProviderCatalogRequest {
            provider: Some("codex".into()),
            account_profiles: BTreeMap::from([("codex".into(), profile.profile_id.clone())]),
            ..Default::default()
        };
        let key =
            crate::runtime::provider_catalog_control::provider_catalog_cache_key(owner, &request);
        // Prime stale entry with matching binary and account revision but old model list.
        let registry = app.lock().await.provider_account_profile_registry();
        let current_rev = crate::runtime::provider_catalog_control::provider_catalog_revision(
            &registry, &request,
        );
        let generation = projection.invalidation_generation();
        let old_catalog = OpenCodeProviderCatalog {
            all: vec![OpenCodeProviderInfo {
                id: "codex".into(),
                name: "codex".into(),
                remote_machine_aliases: Vec::new(),
                models: BTreeMap::from([(
                    "gpt-6-luna".into(),
                    crate::provider::OpenCodeProviderModel {
                        id: "gpt-6-luna".into(),
                        name: "gpt-6-luna".into(),
                        status: "active".into(),
                        aliases: Vec::new(),
                        limit: None,
                        variants: BTreeMap::from([("high".into(), serde_json::json!({}))]),
                        service_tiers: Vec::new(),
                        default_service_tier: None,
                    },
                )]),
            }],
            default: BTreeMap::from([("codex".into(), "gpt-6-luna".into())]),
            connected: vec!["codex".into()],
        };
        assert!(projection.update_scoped_for_revision_if_generation(
            &key,
            old_catalog,
            generation,
            Some(current_rev),
        ));
        projection.invalidate();

        let LocalDaemonResponse::AgentProfileUpdated {
            agent: server_rolled,
            ..
        } = dispatch(crate::local::LocalDaemonRequest::UpdateAgentProfile(
            crate::local::UpdateAgentProfileRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                provider: None,
                account_profile: None,
                model: Some("gpt-6.4-nova".into()),
                effort: None,
                clear_effort: false,
                service_tier: None,
                clear_service_tier: false,
                reason: None,
            },
        ))
        .await
        .expect("stale catalog must refresh once before refusing a named model")
        else {
            panic!("expected AgentProfileUpdated");
        };
        assert_eq!(server_rolled.model(), Some("gpt-6.4-nova"));
    });
}
