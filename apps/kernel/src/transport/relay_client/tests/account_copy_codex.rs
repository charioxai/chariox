// SPDX-License-Identifier: AGPL-3.0-only

//! Native Codex copy follows the public source router and encrypted target transaction.
use super::*;
use crate::account_profile::{ProviderAccountAuthState, ProviderAccountProfileRegistry};

pub(super) async fn check_native_copy(
    root: &Path,
    target: &DaemonConfig,
    source_router: &CommandRouter,
    target_router: &CommandRouter,
    source_profiles: &ProviderAccountProfileRegistry,
    target_profiles: &ProviderAccountProfileRegistry,
) {
    let executable = root.join("codex-copy-check");
    std::fs::write(&executable, "#!/bin/sh\n[ \"$1 $2\" = 'login status' ] || exit 2\n[ -s \"$CODEX_HOME/auth.json\" ] || exit 1\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("CHARIOX_CODEX_BIN", &executable);
    let canary = r#"{"tokens":{"access_token":"synthetic-native-copy"}}"#;
    let profile = source_profiles
        .create_managed("local", "codex", "Native source")
        .unwrap();
    let source_environment = source_profiles
        .resolve_environment("local", "codex", &profile.profile_id)
        .unwrap();
    let source_auth = Path::new(&source_environment["CODEX_HOME"]).join("auth.json");
    std::fs::write(&source_auth, canary).unwrap();
    source_profiles
        .update_observation(
            "local",
            "codex",
            &profile.profile_id,
            ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let request = serde_json::json!({"CopyProviderAccountToKernel": {
        "provider":"codex", "account_profile":profile.profile_id, "operation_id":"native-copy",
        "target_kernel_id":target.daemon_id,
        "target_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&target.relay_public_key),
        "replace":false
    }});
    let response = source_request(source_router, request.clone())
        .await
        .unwrap();
    assert!(!response.to_string().contains("synthetic-native-copy"));
    let id = response["ProviderAccountCopied"]["receipt"]["account_profile"]
        .as_str()
        .unwrap();
    let target_environment = target_profiles
        .resolve_environment("local", "codex", id)
        .unwrap();
    assert_ne!(
        source_environment["CODEX_HOME"],
        target_environment["CODEX_HOME"]
    );
    let target_auth = Path::new(&target_environment["CODEX_HOME"]).join("auth.json");
    assert_eq!(std::fs::read_to_string(&target_auth).unwrap(), canary);
    assert_eq!(
        target_profiles
            .get("local", "codex", id)
            .unwrap()
            .auth_state,
        ProviderAccountAuthState::Authenticated
    );
    assert!(
        crate::provider::resolve_provider_account_credentials(target, "local", "codex", id)
            .unwrap()
            .is_empty(),
        "a Codex copy never injects Vault credentials into launches"
    );
    assert!(
        !crate::provider::provider_account_credential_uses_vault("local", "codex", id).unwrap(),
        "a Codex copy lives only in its native auth store and never creates a Vault record"
    );
    assert!(
        !crate::provider::provider_account_credential_registered("local", "codex", id).unwrap(),
        "a Codex copy registers no Vault credential entry"
    );
    let inbox = source_request(target_router, serde_json::json!({"GetPersonInbox":null}))
        .await
        .unwrap();
    assert!(
        !inbox["PersonInbox"]["cards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|card| card["body"]["notice"]["action"]["account_profile"] == id),
        "a fresh copied account carries a working login and must not raise a sign-in card"
    );
    assert!(!inbox.to_string().contains("synthetic-native-copy"));
    // Both native refresh and a new device login may replace auth.json. Retry
    // must return the same receipt and leave that new lineage alone.
    std::fs::write(&target_auth, "target-independent-login").unwrap();
    std::fs::write(&source_auth, "source-rotated-login").unwrap();
    assert_eq!(
        source_request(source_router, request.clone())
            .await
            .unwrap(),
        response
    );
    assert_eq!(
        std::fs::read_to_string(&target_auth).unwrap(),
        "target-independent-login"
    );
    assert_eq!(
        std::fs::read_to_string(&source_auth).unwrap(),
        "source-rotated-login"
    );
    let inbox = source_request(target_router, serde_json::json!({"GetPersonInbox":null}))
        .await
        .unwrap();
    let cards = inbox["PersonInbox"]["cards"].as_array().unwrap();
    let matching = cards
        .iter()
        .filter(|card| card["body"]["notice"]["action"]["account_profile"] == id)
        .collect::<Vec<_>>();
    assert!(
        matching.is_empty(),
        "replaying a completed copy must not raise a sign-in card"
    );
    let mut conflict = request.clone();
    conflict["CopyProviderAccountToKernel"]["operation_id"] = "native-conflict".into();
    assert_code(
        source_request(source_router, conflict).await,
        "provider_account_copy_conflict",
        "synthetic-native-copy",
    );
    let foreign = request_as(
        target_router,
        serde_json::json!({"GetPersonInbox":null}),
        |caller| {
            caller.user_id = Some("another-owner".into());
        },
    )
    .await;
    if let Ok(inbox) = foreign {
        assert!(!inbox.to_string().contains(id));
    }
    // A stranded copy replaces the already-read advice with an unread recovery
    // card. A successful sign-in clears it, and another expiry can notify again.
    for _ in 0..2 {
        target_profiles
            .update_observation(
                "local",
                "codex",
                id,
                ProviderAccountAuthState::Expired,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        source_request(
            target_router,
            serde_json::json!({"GetProviderAccountProfile":{
                "provider":"codex", "account_profile":id
            }}),
        )
        .await
        .unwrap();
        let inbox = source_request(target_router, serde_json::json!({"GetPersonInbox":null}))
            .await
            .unwrap();
        let card = inbox["PersonInbox"]["cards"]
            .as_array()
            .unwrap()
            .iter()
            .find(|card| card["body"]["notice"]["action"]["account_profile"] == id)
            .unwrap();
        assert!(card["body"]["notice"]["title"]
            .as_str()
            .unwrap()
            .contains("Sign in again on"));
        assert_eq!(card["body"]["notice"]["read"], false);
        assert_eq!(card["body"]["notice"]["priority"], "high");
        target_profiles
            .update_observation(
                "local",
                "codex",
                id,
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        source_request(
            target_router,
            serde_json::json!({"GetProviderAccountProfile":{
                "provider":"codex", "account_profile":id
            }}),
        )
        .await
        .unwrap();
        let inbox = source_request(target_router, serde_json::json!({"GetPersonInbox":null}))
            .await
            .unwrap();
        assert!(!inbox["PersonInbox"]["cards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|card| card["body"]["notice"]["action"]["account_profile"] == id));
    }
    let approval = root.join("approve-copy-target");
    let launches = root.join("copy-target-account-endpoints");
    let quote = |s: &Path| format!("'{}'", s.to_str().unwrap().replace('\'', "'\\''"));
    std::fs::write(&executable, format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo fixture; exit; fi\nwhile [ \"$#\" -gt 0 ]; do if [ \"$1\" = --listen ]; then shift; export CTXFIX_ACCOUNT_LISTEN=\"$1\"; break; fi; shift; done\nexport CTXFIX_ACCOUNT_LOG={}\nexport CTXFIX_ACCOUNT_LOGIN_COMPLETE={}\nexec {} --exact local::provider_requests::catalog::codex_refresh_tests::account_endpoint_child --ignored --nocapture\n",
        quote(&launches), quote(&approval), quote(&std::env::current_exe().unwrap())
    )).unwrap();
    let started = source_request(
        target_router,
        serde_json::json!({"StartProviderLogin":{
            "provider":"codex", "account_profile":id, "method":"device_code"
        }}),
    )
    .await
    .unwrap();
    let login_id = started["ProviderLoginStarted"]["login"]["login_id"]
        .as_str()
        .unwrap();
    std::fs::write(approval, "approve").unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = source_request(
                target_router,
                serde_json::json!({"GetProviderLoginStatus":{
                    "login_id":login_id
                }}),
            )
            .await
            .unwrap();
            if status["ProviderLoginStatus"]["login"]["state"] == "succeeded" {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("independent target sign-in must complete");
    let inbox = source_request(target_router, serde_json::json!({"GetPersonInbox":null}))
        .await
        .unwrap();
    assert!(
        !inbox["PersonInbox"]["cards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|card| card["body"]["notice"]["action"]["account_profile"] == id),
        "independent sign-in must clear copy advice before replay"
    );
    let target_login = std::fs::read_to_string(&target_auth).unwrap();
    assert!(target_login.contains("new-device"));
    assert_eq!(
        source_request(source_router, request).await.unwrap(),
        response
    );
    assert!(std::fs::read_to_string(&target_auth).unwrap() == target_login);
    let inbox = source_request(target_router, serde_json::json!({"GetPersonInbox":null}))
        .await
        .unwrap();
    assert!(
        !inbox["PersonInbox"]["cards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|card| card["body"]["notice"]["action"]["account_profile"] == id),
        "retrying a completed copy must not recreate sign-in advice after independent sign-in"
    );
    crate::provider::shutdown_codex_account_endpoints();
    source_profiles
        .remove_registration("local", "codex", &profile.profile_id)
        .unwrap();
    assert_eq!(
        target_profiles
            .resolve_environment("local", "codex", id)
            .unwrap(),
        target_environment,
        "an independent copy resolves without its source profile or kernel"
    );
    assert!(!std::fs::read_dir(
        target_auth
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
    )
    .unwrap()
    .any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".account-copy-")));

    // Exercise issuance through the real public copy entry, never a seeded vector.
    let issued = source_profiles
        .create_managed("local", "codex", "Renewable issuer")
        .unwrap();
    let sole = source_profiles
        .create_managed("local", "codex", "Unrelated sole holder")
        .unwrap();
    let issued_environment = source_profiles
        .resolve_environment("local", "codex", &issued.profile_id)
        .unwrap();
    let issued_auth = Path::new(&issued_environment["CODEX_HOME"]).join("auth.json");
    let renewable = r#"{"tokens":{"access_token":"synthetic-issued-access","refresh_token":"synthetic-issued-refresh"}}"#;
    std::fs::write(&issued_auth, renewable).unwrap();
    source_profiles
        .update_observation(
            "local",
            "codex",
            &issued.profile_id,
            ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    assert!(!source_profiles
        .credential_is_shared("local", "codex", &issued.profile_id)
        .unwrap());
    assert!(!source_profiles
        .credential_is_shared("local", "codex", &sole.profile_id)
        .unwrap());
    // The official CLI fixture records any revocation: default source logout
    // must take the local-discard path after the public copy has issued a login.
    std::fs::write(&executable,
        "#!/bin/sh\nif [ \"$1 $2\" = 'login status' ]; then [ -s \"$CODEX_HOME/auth.json\" ]; exit; fi\nif [ \"$1\" = logout ]; then : > \"$CODEX_HOME/issued-logout-called\"; rm -f \"$CODEX_HOME/auth.json\"; exit; fi\nexit 2\n",
    ).unwrap();
    let issued_request = serde_json::json!({"CopyProviderAccountToKernel": {
        "provider":"codex", "account_profile":issued.profile_id,
        "operation_id":"native-renewable-issued-copy",
        "target_kernel_id":target.daemon_id,
        "target_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&target.relay_public_key),
        "replace":false
    }});
    assert!(
        request_as(source_router, issued_request.clone(), |caller| {
            caller.user_id = Some("another-owner".into());
        })
        .await
        .is_err(),
        "another owner cannot issue this source login"
    );
    assert!(!source_profiles
        .credential_is_shared("local", "codex", &issued.profile_id)
        .unwrap());
    let first_reply = source_request(source_router, issued_request.clone())
        .await
        .unwrap();
    let copied_id = first_reply["ProviderAccountCopied"]["receipt"]["account_profile"]
        .as_str()
        .unwrap();
    let copied_environment = target_profiles
        .resolve_environment("local", "codex", copied_id)
        .unwrap();
    let copied_auth = Path::new(&copied_environment["CODEX_HOME"]).join("auth.json");
    assert_ne!(
        issued_environment["CODEX_HOME"],
        copied_environment["CODEX_HOME"]
    );
    assert_eq!(std::fs::read_to_string(&copied_auth).unwrap(), renewable);
    assert_eq!(std::fs::read_to_string(&issued_auth).unwrap(), renewable);
    assert!(
        source_profiles
            .credential_is_shared("local", "codex", &issued.profile_id)
            .unwrap(),
        "the actual public export must record SOURCE issuance before handing off bytes"
    );
    assert!(!source_profiles
        .credential_is_shared("local", "codex", &sole.profile_id)
        .unwrap());
    assert!(source_profiles
        .credential_is_shared("another-owner", "codex", &issued.profile_id)
        .is_err());
    assert!(
        source_profiles
            .take_credential_copy_notice("local", "codex", &issued.profile_id, "issuer-machine")
            .unwrap()
            .is_none(),
        "issuing a login is not a received-copy notice"
    );
    assert!(!first_reply.to_string().contains("synthetic-issued"));
    // Simulate a lost first response by making the same public operation again.
    assert_eq!(
        source_request(source_router, issued_request).await.unwrap(),
        first_reply
    );
    let logged_out = source_request(
        source_router,
        serde_json::json!({"LogoutProvider": {
            "provider":"codex", "account_profile":issued.profile_id, "end_everywhere":false
        }}),
    )
    .await
    .unwrap();
    assert_eq!(logged_out["ProviderLoggedOut"]["local_only"], true);
    assert!(
        !issued_auth.exists(),
        "source logout discards only this holder's credential"
    );
    assert!(
        !issued_auth
            .parent()
            .unwrap()
            .join("issued-logout-called")
            .exists(),
        "shared source logout must not ask the provider to revoke the other holder"
    );
    assert_eq!(
        std::fs::read_to_string(&copied_auth).unwrap(),
        renewable,
        "the receiver retains its independent installed login"
    );
    assert_eq!(
        source_profiles
            .get("local", "codex", &issued.profile_id)
            .unwrap()
            .auth_state,
        ProviderAccountAuthState::NotConfigured
    );
    assert!(
        source_profiles
            .credential_is_shared("local", "codex", &issued.profile_id)
            .unwrap(),
        "proven issuance survives a lost reply, retry and local source logout"
    );
    assert!(!source_profiles
        .credential_is_shared("local", "codex", &sole.profile_id)
        .unwrap());
}

async fn copy_logout_event(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<crate::account_profile::CopyLogoutEvent>,
    role: crate::account_profile::CopyLogoutRole,
    phase: Option<crate::account_profile::CopyLogoutPhase>,
) -> crate::account_profile::CopyLogoutEvent {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let event = events
                .recv()
                .await
                .expect("copy/logout observer closed: invalid fixture");
            if event.role == role && phase.is_none_or(|phase| event.phase == phase) {
                return event;
            }
        }
    })
    .await
    .expect("copy/logout observation did not arrive: invalid fixture, not intended RED")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyLogoutSelection {
    Exact,
    CopyLink,
    LogoutLink,
}

fn run_copy_logout_order(export_first: bool, selection: CopyLogoutSelection, end_everywhere: bool) {
    use crate::account_profile::{CopyLogoutPhase as Phase, CopyLogoutRole as Role};
    run_async_with_large_test_stack("copy-logout-order", move || async move {
        let _relay = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let _restore = Environment(
            ["HOME", "CHARIOX_CODEX_BIN", "CHARIOX_LOG_DIR"]
                .into_iter()
                .map(|name| (name, std::env::var_os(name)))
                .collect(),
        );
        std::env::set_var("HOME", root.join("home"));
        std::env::set_var("CHARIOX_LOG_DIR", root.join("logs"));
        let executable = root.join("codex-copy-logout");
        std::fs::write(
            &executable,
            r#"#!/bin/sh
if [ "$1 $2" = 'login status' ]; then [ -s "$CODEX_HOME/auth.json" ]; exit $?; fi
if [ "$1" = logout ]; then
 : > "$CODEX_HOME/revoked"
 rm -f "$CODEX_HOME/auth.json"
 exit 0
fi
exit 90
"#,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("CHARIOX_CODEX_BIN", &executable);
        let mut source = config(&root, "logout-source");
        let mut target = config(&root, "logout-target");
        target.user_config.credential_vault.unlock_policy =
            crate::config::CredentialVaultUnlockPolicy::Always;
        let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_url = format!("http://{}", cloud.local_addr().unwrap());
        source.cloud_relay.as_mut().unwrap().api_url = cloud_url.clone();
        target.cloud_relay.as_mut().unwrap().api_url = cloud_url;
        let peers: Vec<_> = [&source, &target].into_iter().map(|config| serde_json::json!({
            "targetId": config.daemon_id, "peer": {
                "relayRealmId": "copy-realm", "machineId": config.host_machine_id,
                "kernelId": config.daemon_id, "relayPublicKey": config.relay_public_key,
                "keyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key)
            }
        })).collect();
        let (stop_cloud, mut stopped_cloud) = watch::channel(false);
        let cloud_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                tokio::select! {
                    _ = stopped_cloud.changed() => break,
                    accepted = cloud.accept() => {
                        let (mut socket, _) = accepted.unwrap();
                        let mut request = [0u8;8192];
                        let _ = socket.read(&mut request).await.unwrap();
                        let body = serde_json::json!({"peers": &peers}).to_string();
                        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body);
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
        let relay_registry = relay.registry();
        let url = format!("ws://{}", listener.local_addr().unwrap());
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
        let profiles = source_app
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
        wait_for_copy_peer(relay_registry.clone(), &source.daemon_id).await;
        wait_for_copy_peer(relay_registry, &target.daemon_id).await;
        for config in [&source, &target] {
            crate::secret::unlock_chariox_encrypted_vault(
                PathBuf::from(&config.user_config.credential_vault.path),
                "fixture-pass",
                crate::secret::VaultUnlockLease::KernelShutdown,
            )
            .unwrap();
        }
        let profile = profiles
            .create_managed("local", "codex", "Copy source")
            .unwrap();
        let environment = profiles
            .resolve_environment("local", "codex", &profile.profile_id)
            .unwrap();
        let source_home = PathBuf::from(&environment["CODEX_HOME"]);
        std::fs::write(
            source_home.join("auth.json"),
            r#"{"tokens":{"access_token":"synthetic-copy","refresh_token":"synthetic-renewable"}}"#,
        )
        .unwrap();
        profiles
            .update_observation(
                "local",
                "codex",
                &profile.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let linked = if selection != CopyLogoutSelection::Exact {
            let response = source_request(&source_router,serde_json::json!({"CopyProviderAccountToKernel":{
                "provider":"codex","account_profile":profile.profile_id,"operation_id":"same-kernel-alias",
                "target_kernel_id":source.daemon_id,
                "target_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&source.relay_public_key),
                "replace":false
            }})).await.unwrap();
            Some(
                response["ProviderAccountCopied"]["receipt"]["account_profile"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            )
        } else {
            None
        };
        let copy_profile = if selection == CopyLogoutSelection::CopyLink {
            linked.as_ref().unwrap()
        } else {
            &profile.profile_id
        };
        let logout_profile = if selection == CopyLogoutSelection::LogoutLink {
            linked.as_ref().unwrap()
        } else {
            &profile.profile_id
        };
        let pause = if export_first {
            Phase::ExportRead
        } else {
            Phase::LogoutChoice
        };
        let mut events = profiles
            .observe_copy_logout_for_test("local", "codex", &profile.profile_id, pause)
            .unwrap();
        let copy_request = serde_json::json!({"CopyProviderAccountToKernel":{
            "provider":"codex","account_profile":copy_profile,"operation_id":"copy-logout-order",
            "target_kernel_id":target.daemon_id,
            "target_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&target.relay_public_key),
            "replace":false
        }});
        let logout_request = serde_json::json!({"LogoutProvider":{
            "provider":"codex","account_profile":logout_profile,"end_everywhere":end_everywhere
        }});
        let copy = || {
            let router = source_router.clone();
            let request = copy_request.clone();
            tokio::spawn(async move { source_request(&router, request).await })
        };
        let logout = || {
            let router = source_router.clone();
            let request = logout_request.clone();
            tokio::spawn(async move { source_request(&router, request).await })
        };
        let (copied, logged_out) = if export_first {
            let copy_task = copy();
            let mut held =
                copy_logout_event(&mut events, Role::Export, Some(Phase::ExportRead)).await;
            let logout_task = logout();
            let acquired = copy_logout_event(&mut events, Role::Logout, None).await;
            match acquired.phase {
                Phase::Acquired => {
                    // BEFORE: the actual logout completes while already-read bytes are held.
                    let logged_out = logout_task.await.unwrap();
                    held.release.take().unwrap().send(()).unwrap();
                    (copy_task.await.unwrap(), logged_out)
                }
                Phase::Contended => {
                    held.release.take().unwrap().send(()).unwrap();
                    (copy_task.await.unwrap(), logout_task.await.unwrap())
                }
                other => panic!("invalid acquisition observation: {other:?}"),
            }
        } else {
            let logout_task = logout();
            let mut held =
                copy_logout_event(&mut events, Role::Logout, Some(Phase::LogoutChoice)).await;
            let copy_task = copy();
            let acquired = copy_logout_event(&mut events, Role::Export, None).await;
            match acquired.phase {
                Phase::Acquired => {
                    // BEFORE: the actual public copy completes before ordinary logout proceeds.
                    let copied = copy_task.await.unwrap();
                    held.release.take().unwrap().send(()).unwrap();
                    (copied, logout_task.await.unwrap())
                }
                Phase::Contended => {
                    held.release.take().unwrap().send(()).unwrap();
                    let logged_out = logout_task.await.unwrap();
                    (copy_task.await.unwrap(), logged_out)
                }
                other => panic!("invalid acquisition observation: {other:?}"),
            }
        };
        let source_read_failure = if !export_first && copied.is_err() {
            Some(
                copy_logout_event(&mut events, Role::Export, Some(Phase::SourceReadFailed))
                    .await
                    .source_read_failure
                    .expect("missing source-boundary cause: invalid fixture"),
            )
        } else {
            None
        };
        if export_first && !end_everywhere {
            // Validate the joined target result before a source-order assertion can fail.
            let result = copied
                .as_ref()
                .expect("copy-first native setup failed: INVALID, not an intended ordering RED");
            let id = result["ProviderAccountCopied"]["receipt"]["account_profile"]
                .as_str()
                .expect("copy-first returned no installed receipt: INVALID native fixture");
            assert_eq!(
                target_profiles
                    .get("local", "codex", id)
                    .unwrap()
                    .auth_state,
                ProviderAccountAuthState::Authenticated,
                "target setup must complete before crediting a source ordering failure"
            );
        }
        let progress = source_request(
            &source_router,
            serde_json::json!({"ListProviderAccountProfiles":{}}),
        )
        .await
        .unwrap();
        let _ = stop_source.send(true);
        let _ = stop_target.send(true);
        let _ = source_task.await;
        let _ = target_task.await;
        let _ = stop_cloud.send(true);
        let _ = cloud_task.await;
        let _ = stop_relay.send(());
        let _ = relay_task.await;
        for config in [&source, &target] {
            crate::secret::lock_chariox_encrypted_vault(PathBuf::from(
                &config.user_config.credential_vault.path,
            ))
            .unwrap();
        }
        let logged_out = logged_out.unwrap();
        assert!(
            logged_out
                .get("ProviderLoggedOut")
                .is_some_and(serde_json::Value::is_object),
            "the public logout must return ProviderLoggedOut: {logged_out}"
        );
        assert_eq!(
            logged_out["ProviderLoggedOut"]["account_profile"],
            logout_profile.as_str(),
            "the public response retains the requested resolved identity"
        );
        assert!(!source_home.join("auth.json").exists());
        if end_everywhere {
            assert_eq!(
                logged_out["ProviderLoggedOut"]["local_only"], false,
                "explicit end-everywhere keeps ordinary provider logout even after source issuance: {logged_out}"
            );
            assert!(source_home.join("revoked").exists());
            assert!(profiles
                .credential_is_shared("local", "codex", &profile.profile_id)
                .unwrap());
        } else if export_first {
            assert_eq!(logged_out["ProviderLoggedOut"]["local_only"],true,
                "a copy that read the renewable login first must durably issue before default logout decides");
            assert!(
                !source_home.join("revoked").exists(),
                "default source logout must not run ordinary provider logout after export"
            );
            let copied = copied.unwrap();
            let id = copied["ProviderAccountCopied"]["receipt"]["account_profile"]
                .as_str()
                .unwrap();
            assert_eq!(
                target_profiles
                    .get("local", "codex", id)
                    .unwrap()
                    .auth_state,
                ProviderAccountAuthState::Authenticated
            );
            assert!(profiles
                .credential_is_shared("local", "codex", &profile.profile_id)
                .unwrap());
        } else {
            assert_eq!(
                logged_out["ProviderLoggedOut"]["local_only"], false,
                "the ordinary logout must contain an explicit false field: {logged_out}"
            );
            assert!(
                source_home.join("revoked").exists(),
                "sole-holder logout actually completes ordinary provider logout"
            );
            assert!(copied.is_err(),"a logout that owns the account first must finish before copy can read or return a usable login");
            let error = copied.as_ref().unwrap_err();
            assert!(
                matches!(error, DaemonError::ProviderAccountCopy { code, retryable: false, .. }
                if *code == "provider_account_copy_profile"),
                "different public cause is INVALID fixture: {error}"
            );
            let public = crate::transport::kernel_protocol::map_kernel_error(error);
            assert_eq!(public.code, "provider_account_copy_profile");
            assert!(!public.retryable);
            let cause =
                source_read_failure.expect("no actual source export error: INVALID fixture");
            assert_eq!(cause.owner, "local");
            assert_eq!(cause.provider, "codex");
            assert_eq!(cause.requested, copy_profile.as_str());
            assert_eq!(cause.source, profile.profile_id);
            assert_eq!(
                cause.operation,
                Some("export account profile"),
                "an unrelated materialization error is INVALID, not expected missing-login proof"
            );
            let expected = format!(
                "codex account profile `{}` has no transferable credentials",
                profile.profile_id
            );
            assert_eq!(
                cause.message.as_deref(),
                Some(expected.as_str()),
                "different source error/cause is INVALID fixture, never a PASS or intended RED"
            );

            assert!(target_profiles
                .list("local", Some("codex"))
                .unwrap()
                .iter()
                .all(|profile| profile.auth_state != ProviderAccountAuthState::Authenticated));
        }
        assert!(
            !progress.to_string().contains("synthetic-renewable"),
            "public progress never includes login contents"
        );
    });
}

#[test]
fn native_public_copy_first_serializes_default_logout_after_durable_issuance() {
    crate::test_support::isolated_env_test!();
    run_copy_logout_order(true, CopyLogoutSelection::Exact, false);
}

#[test]
fn native_public_logout_first_finishes_before_copy_can_read_login() {
    crate::test_support::isolated_env_test!();
    run_copy_logout_order(false, CopyLogoutSelection::Exact, false);
}

#[test]
fn native_public_linked_copy_uses_the_root_logout_gate_and_issued_provenance() {
    crate::test_support::isolated_env_test!();
    run_copy_logout_order(true, CopyLogoutSelection::CopyLink, false);
}

#[test]
fn native_public_link_logout_keeps_its_requested_identity_under_the_root_gate() {
    crate::test_support::isolated_env_test!();
    run_copy_logout_order(true, CopyLogoutSelection::LogoutLink, false);
}

#[test]
fn native_public_explicit_end_everywhere_keeps_ordinary_logout_after_issuance() {
    crate::test_support::isolated_env_test!();
    run_copy_logout_order(true, CopyLogoutSelection::Exact, true);
}

#[test]
fn codex_copy_succeeds_immediately_when_target_vault_is_locked() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("codex-copy-locked-target-vault", move || async move {
        let _relay = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let _restore = Environment(
            ["HOME", "CHARIOX_CODEX_BIN", "CHARIOX_LOG_DIR"]
                .into_iter()
                .map(|name| (name, std::env::var_os(name)))
                .collect(),
        );
        std::env::set_var("HOME", root.join("native-home"));
        std::env::set_var("CHARIOX_LOG_DIR", root.join("logs"));
        let executable = root.join("codex-locked-vault");
        std::fs::write(
            &executable,
            "#!/bin/sh\n[ \"$1 $2\" = 'login status' ] || exit 2\n[ -s \"$CODEX_HOME/auth.json\" ] || exit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("CHARIOX_CODEX_BIN", &executable);
        let mut source = config(&root, "codex-locked-source");
        let mut target = config(&root, "codex-locked-target");
        target.user_config.credential_vault.unlock_policy =
            crate::config::CredentialVaultUnlockPolicy::Always;
        let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_url = format!("http://{}", cloud.local_addr().unwrap());
        source.cloud_relay.as_mut().unwrap().api_url = cloud_url.clone();
        target.cloud_relay.as_mut().unwrap().api_url = cloud_url;
        let peers: Vec<_> = [&source, &target]
            .into_iter()
            .map(|config| {
                serde_json::json!({
                    "targetId": config.daemon_id, "peer": {
                        "relayRealmId": "copy-realm", "machineId": config.host_machine_id,
                        "kernelId": config.daemon_id, "relayPublicKey": config.relay_public_key,
                        "keyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key)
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
                        let mut request = [0u8; 8192];
                        let _ = socket.read(&mut request).await.unwrap();
                        let body = serde_json::json!({"peers": &peers}).to_string();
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
        let relay_registry = relay.registry();
        let url = format!("ws://{}", listener.local_addr().unwrap());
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
        wait_for_copy_peer(relay_registry.clone(), &source.daemon_id).await;
        wait_for_copy_peer(relay_registry, &target.daemon_id).await;

        // Keep BOTH source and target Vaults created and locked throughout the entire copy.
        let source_vault = PathBuf::from(&source.user_config.credential_vault.path);
        let target_vault = PathBuf::from(&target.user_config.credential_vault.path);
        for vault in [&source_vault, &target_vault] {
            if let Some(parent) = vault.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            crate::secret::create_chariox_encrypted_vault_for_test(vault, "fixture-pass").unwrap();
            assert!(
                !crate::secret::chariox_encrypted_vault_status(vault)
                    .unwrap()
                    .unlocked,
                "fixture: Vault must be locked before Codex copy"
            );
        }
        let target_vault_before = std::fs::read(&target_vault).unwrap();

        let seed_codex = |label: &str, token: &str| {
            let profile = source_profiles
                .create_managed("local", "codex", label)
                .unwrap();
            let env = source_profiles
                .resolve_environment("local", "codex", &profile.profile_id)
                .unwrap();
            let auth = format!(r#"{{"tokens":{{"access_token":"{token}"}}}}"#);
            std::fs::write(Path::new(&env["CODEX_HOME"]).join("auth.json"), &auth).unwrap();
            source_profiles
                .update_observation(
                    "local",
                    "codex",
                    &profile.profile_id,
                    ProviderAccountAuthState::Authenticated,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
            (profile.profile_id, auth)
        };

        // 1. Push copy (`CopyProviderAccountToKernel`) succeeds immediately with locked target Vault.
        let (push_id, push_auth) = seed_codex("Locked push", "synthetic-locked-push");
        let target_thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(&target.relay_public_key);
        let pushed = source_request(
            &source_router,
            serde_json::json!({"CopyProviderAccountToKernel": {
                "provider": "codex",
                "account_profile": push_id,
                "operation_id": "codex-locked-push",
                "target_kernel_id": target.daemon_id,
                "target_key_thumbprint": target_thumbprint,
                "replace": false
            }}),
        )
        .await
        .expect("Codex push copy must succeed when target Vault is locked");
        let pushed_profile = pushed["ProviderAccountCopied"]["receipt"]["account_profile"]
            .as_str()
            .expect("Codex push copy must return ProviderAccountCopied, not Waiting");
        let pushed_env = target_profiles
            .resolve_environment("local", "codex", pushed_profile)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(Path::new(&pushed_env["CODEX_HOME"]).join("auth.json"))
                .unwrap(),
            push_auth
        );
        assert!(!crate::provider::provider_account_credential_registered(
            "local",
            "codex",
            pushed_profile
        )
        .unwrap());

        // 2. Pull copy (`CopyProviderAccountFromKernel`) succeeds immediately with locked target Vault.
        let (pull_id, pull_auth) = seed_codex("Locked pull", "synthetic-locked-pull");
        // Wait for the source kernel to publish the new login offer to the relay.
        for _ in 0..200 {
            let offers = source_request(
                &target_router,
                serde_json::json!({"ListProviderAccountCopyOffers":{}}),
            )
            .await
            .unwrap();
            if offers["ProviderAccountCopyOffers"]["offers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|offer| {
                    offer["provider"] == "codex"
                        && offer["account_profile"] == pull_id
                        && offer["source_kernel_id"] == source.daemon_id
                })
            {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        let source_thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(&source.relay_public_key);
        let pulled = source_request(
            &target_router,
            serde_json::json!({"CopyProviderAccountFromKernel": {
                "provider": "codex",
                "account_profile": pull_id,
                "operation_id": "codex-locked-pull",
                "source_kernel_id": source.daemon_id,
                "source_key_thumbprint": source_thumbprint,
                "replace": false
            }}),
        )
        .await
        .expect("Codex pull copy must succeed when receiving Vault is locked");
        let pulled_profile = pulled["ProviderAccountCopied"]["receipt"]["account_profile"]
            .as_str()
            .expect("Codex pull copy must return ProviderAccountCopied, not Waiting");
        let pulled_env = target_profiles
            .resolve_environment("local", "codex", pulled_profile)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(Path::new(&pulled_env["CODEX_HOME"]).join("auth.json"))
                .unwrap(),
            pull_auth
        );
        assert!(!crate::provider::provider_account_credential_registered(
            "local",
            "codex",
            pulled_profile
        )
        .unwrap());
        assert_eq!(
            std::fs::read(&target_vault).unwrap(),
            target_vault_before,
            "Codex copies must leave the locked target Vault untouched"
        );
        assert!(
            !crate::secret::chariox_encrypted_vault_status(&target_vault)
                .unwrap()
                .unlocked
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
        let _ = stop_relay.send(());
        relay_task.await.unwrap();
        let _ = stop_cloud.send(true);
        cloud_task.await.unwrap();
    });
}

#[test]
fn native_public_confirmed_copy_survives_a_late_unavailable_answer() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("copy-late-answer", move || async move {
        let _relay = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let _restore = Environment(
            ["HOME", "CHARIOX_CLAUDE_BIN", "CHARIOX_LOG_DIR"]
                .into_iter()
                .map(|name| (name, std::env::var_os(name)))
                .collect(),
        );
        std::env::set_var("HOME", root.join("home"));
        std::env::set_var("CHARIOX_LOG_DIR", root.join("logs"));
        let executable = root.join("claude-delayed-copy");
        std::fs::write(
            &executable,
            r#"#!/bin/sh
if [ "$1" = --version ]; then echo 2.2.0; exit 0; fi
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"num_turns":1,"usage":{"output_tokens":7},"result":"OK"}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("CHARIOX_CLAUDE_BIN", &executable);
        let mut source = config(&root, "late-source");
        let mut target = config(&root, "late-target");
        target.user_config.credential_vault.unlock_policy =
            crate::config::CredentialVaultUnlockPolicy::Always;
        let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_url = format!("http://{}", cloud.local_addr().unwrap());
        source.cloud_relay.as_mut().unwrap().api_url = cloud_url.clone();
        target.cloud_relay.as_mut().unwrap().api_url = cloud_url;
        let peers: Vec<_> = [&source, &target].into_iter().map(|config| serde_json::json!({
            "targetId": config.daemon_id, "peer": {
                "relayRealmId": "copy-realm", "machineId": config.host_machine_id,
                "kernelId": config.daemon_id, "relayPublicKey": config.relay_public_key,
                "keyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key)
            }
        })).collect();
        let (stop_cloud, mut stopped_cloud) = watch::channel(false);
        let cloud_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                tokio::select! {
                    _ = stopped_cloud.changed() => break,
                    accepted = cloud.accept() => {
                        let (mut socket, _) = accepted.unwrap();
                        let mut request = [0u8;8192];
                        let _ = socket.read(&mut request).await.unwrap();
                        let body = serde_json::json!({"peers": &peers}).to_string();
                        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body);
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
        let relay_registry = relay.registry();
        let url = format!("ws://{}", listener.local_addr().unwrap());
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
        let profiles = source_app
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
            source_state.clone(),
            stopped_source,
            url.clone(),
            source.relay_token.clone().unwrap(),
        ));
        let target_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            target_router.clone(),
            target_state.clone(),
            stopped_target,
            url,
            target.relay_token.clone().unwrap(),
        ));
        wait_for_copy_peer(relay_registry.clone(), &source.daemon_id).await;
        wait_for_copy_peer(relay_registry, &target.daemon_id).await;
        for config in [&source, &target] {
            crate::secret::unlock_chariox_encrypted_vault(
                PathBuf::from(&config.user_config.credential_vault.path),
                "fixture-pass",
                crate::secret::VaultUnlockLease::KernelShutdown,
            )
            .unwrap();
        }

        let profile = profiles
            .create_managed("local", "claude", "Delayed-answer source")
            .unwrap();
        crate::provider::store_provider_account_credential(
            &source,
            "local",
            "claude",
            &profile.profile_id,
            "sk-ant-oat01-SYNTHETIC-late-copy",
            false,
        )
        .unwrap();
        profiles
            .update_observation(
                "local",
                "claude",
                &profile.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let target_vault = PathBuf::from(&target.user_config.credential_vault.path);
        crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
        let operation = "native-late-copy-answer";
        let binding = crate::provider_account_copy::ProviderAccountCopyBinding {
            operation_id: operation.into(),
            provider: "claude".into(),
            source_profile_id: profile.profile_id.clone(),
            source_kernel_id: source.daemon_id.clone(),
            source_key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                &source.relay_public_key,
            ),
            target_kernel_id: target.daemon_id.clone(),
            target_key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                &target.relay_public_key,
            ),
            replace: false,
        };
        let expected = serde_json::to_value(
            crate::provider_account_copy::ProviderAccountCopyReceipt::installed(&binding),
        )
        .unwrap();
        let request = serde_json::json!({"CopyProviderAccountToKernel": {
            "provider":"claude", "account_profile":profile.profile_id,
            "operation_id":operation, "target_kernel_id":target.daemon_id,
            "target_key_thumbprint":binding.target_key_thumbprint, "replace":false
        }});
        let mut settled = source_router
            .runtime_state()
            .test_observe_account_copy_background_settlement(binding.clone());
        let waiting = source_request(&source_router, request.clone())
            .await
            .unwrap();
        assert_eq!(
            waiting["ProviderAccountCopyWaiting"]["wait"]["operation_id"],
            operation
        );
        assert!(target_profiles
            .find("local", "claude", &binding.target_profile_id())
            .unwrap()
            .is_none());

        let (observer, mut observations) = tokio::sync::mpsc::unbounded_channel();
        target_state
            .write()
            .await
            .test_set_authenticated_peer_request_observer(observer);
        source_request(
            &target_router,
            serde_json::json!({"UnlockCredentialVault": {
                "passphrase":"fixture-pass", "duration":{"kind":"once"}, "surface":"vault_window"
            }}),
        )
        .await
        .unwrap();
        use super::super::super::connection_state::TestPeerRequestObservation;
        let observed = tokio::time::timeout(Duration::from_secs(15), observations.recv())
            .await
            .expect(
                "INVALID fixture: the actual background install did not reach receiving admission",
            )
            .expect("INVALID fixture: the receiving observer closed");
        let TestPeerRequestObservation::InstallProviderAccountCopy {
            operation_id,
            release,
        } = observed;
        assert_eq!(operation_id, operation);
        target_state
            .write()
            .await
            .test_clear_authenticated_peer_request_observer();
        let (target_finished, target_reply) = tokio::sync::oneshot::channel();
        let delayed_reply = {
            let mut state = source_state.write().await;
            assert_eq!(
                state.pending_peer_requests.len(),
                1,
                "only the paused real install may own this reply channel"
            );
            let pending = state.pending_peer_requests.values_mut().next().unwrap();
            std::mem::replace(&mut pending.sender, target_finished)
        };
        // Receive the real target response without releasing its original source await.
        release.send(()).unwrap();
        let actual_reply = tokio::time::timeout(Duration::from_secs(15), target_reply)
            .await
            .expect("INVALID fixture: the actual target operation did not finish")
            .expect("INVALID fixture: the actual target response channel closed");
        assert_eq!(actual_reply.from_daemon_id, target.daemon_id);
        assert!(
            actual_reply.error.is_none() && actual_reply.encrypted_response.is_some(),
            "INVALID fixture: the real target operation must return an encrypted answer"
        );
        let confirmed = source_request(&source_router, request.clone())
            .await
            .expect("INVALID fixture: the same-operation public receipt lookup failed");
        assert_eq!(confirmed["ProviderAccountCopied"]["receipt"], expected);
        assert_eq!(
            target_profiles
                .get("local", "claude", &binding.target_profile_id())
                .unwrap()
                .auth_state,
            ProviderAccountAuthState::Authenticated
        );
        let committed = (
            std::fs::read(target.account_profile_registry_path()).unwrap(),
            std::fs::read(&target_vault).unwrap(),
        );
        assert!(
            matches!(
                settled.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ),
            "INVALID fixture: the original answer settled before the public receipt was confirmed"
        );
        // Closing the held real channel produces the ordinary unavailable result.
        drop(delayed_reply);
        let late_answer = tokio::time::timeout(Duration::from_secs(15), settled)
            .await
            .expect("INVALID fixture: the background settlement observation did not arrive")
            .expect("INVALID fixture: the background settlement observer closed");
        assert!(
            matches!(late_answer,
            crate::provider_account_copy::ProviderAccountCopyProgress::Failed { operation_id, code }
            if operation_id == operation && code == "provider_account_copy_unavailable"),
            "the observed late background answer must be the real unavailable result"
        );
        let progress = review_copy_progress(&source_router, operation).await;
        assert_eq!(
            progress["status"], "installed",
            "a completed earlier unavailable answer must retain the confirmed receipt: {progress}"
        );
        assert_eq!(progress["receipt"], expected);
        assert_eq!(
            source_request(&source_router, request.clone())
                .await
                .unwrap(),
            confirmed,
            "the next ordinary retry must return the exact confirmed receipt"
        );
        let mut changed_binding = request;
        changed_binding["CopyProviderAccountToKernel"]["replace"] = true.into();
        assert_code(
            source_request(&source_router, changed_binding).await,
            "provider_account_copy_conflict",
            "sk-ant-oat01-SYNTHETIC-late-copy",
        );
        assert_eq!(
            std::fs::read(target.account_profile_registry_path()).unwrap(),
            committed.0
        );
        assert_eq!(
            std::fs::read(&target_vault).unwrap(),
            committed.1,
            "receipt reads and late settlement cannot install again"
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
        let _ = stop_relay.send(());
        relay_task.await.unwrap();
        let _ = stop_cloud.send(true);
        cloud_task.await.unwrap();
    });
}
