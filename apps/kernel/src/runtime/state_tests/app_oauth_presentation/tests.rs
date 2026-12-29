// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// Row 951: the binding wait ends when the owner cancels from the App, so the binding card
/// closes and the unbound credential is removed.
#[tokio::test]
async fn the_binding_wait_ends_when_the_flow_binding_is_denied() {
    let (notify, mut rx) = tokio::sync::watch::channel(OAuthFlowSnapshot {
        flow_id: "oauth-1".into(),
        installation_id: "inst-mail".into(),
        provider_id: "google".into(),
        state: OAuthFlowState::Completed,
        authorization_url: String::new(),
        redirect_uri: String::new(),
        vault_credential_id: Some("mail-google".into()),
        error_code: None,
        error_message: None,
        binding_status: Some(AppOAuthBindingStatus::AwaitingApproval),
        bound_account: None,
    });
    let waiting = tokio::spawn(async move { oauth_binding_cancelled(&mut rx).await });
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    notify.send_modify(|snap| snap.binding_status = Some(AppOAuthBindingStatus::Denied));
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the binding wait ends")
        .unwrap();
}

/// Row 1380: post-OAuth binding card uses plain words instead of installation_id/auth_kind/host:port jargon.
#[test]
fn the_binding_card_uses_plain_words_without_technical_jargon() {
    let mail_endpoints = vec![
        AppAccountEndpoint {
            host: "imap.gmail.com".into(),
            port: 993,
            starttls: false,
        },
        AppAccountEndpoint {
            host: "smtp.gmail.com".into(),
            port: 465,
            starttls: false,
        },
    ];
    let (title, body) = format_oauth_binding_card(
        "Mail",
        "Google",
        "miguel@gmail.com",
        is_mail_oauth(Some("com.chariox.mail"), &mail_endpoints),
        &mail_endpoints,
        None,
    );
    assert_eq!(title, "Connect Google to Mail");
    assert_eq!(
        body,
        "Let Mail use your Google account miguel@gmail.com for email? \
             The sign-in is used only with imap.gmail.com and smtp.gmail.com."
    );
    assert!(!body.contains("auth_kind"));
    assert!(!body.contains("993"));
    assert!(!body.contains("phone-9-1"));

    let (_, asked) = format_oauth_binding_card(
        "Mail",
        "Google",
        "miguel@gmail.com",
        true,
        &mail_endpoints[..1],
        Some("Scout"),
    );
    assert_eq!(
        asked,
        "Scout asks: let Mail use your Google account miguel@gmail.com for email? \
             The sign-in is used only with imap.gmail.com."
    );

    assert_eq!(friendly_app_name_from_id("com.chariox.mail"), "Mail");
}

struct NoopVaultStore;
impl OAuthVaultFlowStore for NoopVaultStore {
    fn load_client_config(
        &self,
        _vault_key: &str,
    ) -> Result<
        Option<crate::runtime::app_oauth::OAuthClientVaultConfig>,
        crate::runtime::app_oauth::OAuthError,
    > {
        Ok(None)
    }
    fn store_oauth_credential(
        &self,
        _credential_id: &str,
        _allowed_hosts: &[String],
        _username: Option<&str>,
        _credential: &crate::runtime::app_oauth::StoredOAuthCredential,
    ) -> Result<(), OAuthError> {
        Ok(())
    }
    fn delete_oauth_credential(&self, _credential_id: &str) -> Result<(), OAuthError> {
        Ok(())
    }
}

fn sample_oauth_spec(origin_client: Option<UiClient>) -> AppOAuthPresentationSpec {
    AppOAuthPresentationSpec {
        owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
        origin_client,
        session_id: String::new(),
        installation_id: "app_374e367c".into(),
        app_id: Some("com.chariox.mail".into()),
        app_display_name: "Mail".into(),
        provider_id: "google".into(),
        asker: SignInAsker::Person,
        email: "miguel@gmail.com".into(),
        flow_id: "oauth-r1379".into(),
        authorization_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
        vault_credential_id: "mail-oauth-google".into(),
        tcp_endpoints: vec![],
        account: "miguel".into(),
        credential: "mail-account".into(),
        pre_existing_credential: false,
        vault_store: Arc::new(NoopVaultStore),
    }
}

/// Row 1379: OAuth brings Browser forward via UiSurfaces and returns focus to Mail when done,
/// while remaining best-effort when no screen is open.
#[tokio::test]
async fn oauth_ui_surface_brings_browser_to_front_and_returns_to_calling_app() {
    let worktree = crate::test_support::TestWorktree::new("oauth-r1379");
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = crate::DaemonApp::bootstrap(config).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        2,
    );
    let state = router.runtime_state().clone();

    // With no open screen, best-effort calls return false without failing or blocking.
    let spec_without_screen = sample_oauth_spec(None);
    assert!(
        !state
            .bring_oauth_browser_to_front(&spec_without_screen)
            .await
    );
    assert!(!state.return_to_calling_app(&spec_without_screen).await);

    let client = UiClient {
        id: "phone-client-1".into(),
        person: crate::session::DEFAULT_LOCAL_USER_ID.into(),
    };
    let mut stream = state
        .ui_surfaces
        .open_stream("sub-r1379", &client, "pub-key-1")
        .expect("open ui surface stream");
    let registrations: Vec<_> = crate::runtime::ui_surface::catalogue()
        .iter()
        .filter(|a| a.name == "app.open" || a.name == "app.open_installed")
        .cloned()
        .collect();
    state
        .ui_surfaces
        .register(
            &client,
            crate::local::RegisterUiSurfaceRequest {
                subscription_request_id: "sub-r1379".into(),
                name: "Phone".into(),
                kind: crate::local::UiSurfaceKind::Phone,
                registrations,
                state: serde_json::json!({ "focused_at_ms": 100 }),
                resume_surface_id: None,
            },
        )
        .expect("register phone ui surface");

    let spec = sample_oauth_spec(Some(client.clone()));
    let surfaces = state.ui_surfaces.clone();
    let responder = tokio::spawn(async move {
        let mut seen = Vec::new();
        for _ in 0..2 {
            let Some(event) = stream.events.recv().await else {
                break;
            };
            if let crate::transport::kernel_protocol::KernelEvent::UiActionRequested {
                call_id,
                action,
                input,
                ..
            } = event
            {
                seen.push((action, input));
                surfaces
                    .answer(
                        &client,
                        crate::local::AnswerUiActionRequest {
                            call_id,
                            ok: true,
                            value: Some(serde_json::json!({ "opened": true })),
                            code: None,
                            message: None,
                        },
                    )
                    .expect("answer ui action");
            }
        }
        seen
    });

    assert!(state.bring_oauth_browser_to_front(&spec).await);
    assert!(state.return_to_calling_app(&spec).await);

    let seen = tokio::time::timeout(Duration::from_secs(5), responder)
        .await
        .expect("responder finishes")
        .unwrap();
    let expected_daemon_id = state.owned.config_projection.snapshot().daemon_id;
    assert!(!expected_daemon_id.trim().is_empty());
    assert_eq!(
        seen,
        vec![
            (
                "app.open".to_owned(),
                serde_json::json!({ "app": "browser" })
            ),
            (
                "app.open_installed".to_owned(),
                serde_json::json!({
                    "app": "app_374e367c",
                    "machine": expected_daemon_id,
                })
            ),
        ]
    );
}

fn awaiting_flow() -> (tokio::sync::watch::Sender<OAuthFlowSnapshot>, FlowReceiver) {
    tokio::sync::watch::channel(OAuthFlowSnapshot {
        flow_id: "oauth-r1379".into(),
        installation_id: "app_374e367c".into(),
        provider_id: "google".into(),
        state: OAuthFlowState::AwaitingCallback,
        authorization_url: String::new(),
        redirect_uri: String::new(),
        vault_credential_id: None,
        error_code: None,
        error_message: None,
        binding_status: None,
        bound_account: None,
    })
}

/// Plays `looks` in order (then repeats the last one) and counts them.
fn scripted_looks(
    looks: Vec<OAuthTabLook>,
) -> (
    Arc<std::sync::atomic::AtomicUsize>,
    impl FnMut() -> std::future::Ready<OAuthTabLook>,
) {
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    let look = move || {
        let n = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::future::ready(looks[n.min(looks.len() - 1)])
    };
    (count, look)
}

/// Row 1379: the Browser's tab list says whether the sign-in page is still open.
#[test]
fn the_sign_in_tab_is_read_from_the_browser_tab_list() {
    let open = serde_json::json!({
        "generation": 3,
        "tabs": [{"tab_id": "host-tab-other"}, {"tab_id": "host-tab-signin"}],
        "_state_signal": 7
    });
    assert_eq!(
        look_for_oauth_tab(&open, "host-tab-signin"),
        OAuthTabLook::Open { signal: Some(7) }
    );
    assert_eq!(
        look_for_oauth_tab(&open, "host-tab-gone"),
        OAuthTabLook::Closed
    );
    let stopped = serde_json::json!({"state": "stopped", "generation": 3, "tabs": []});
    assert_eq!(
        look_for_oauth_tab(&stopped, "host-tab-signin"),
        OAuthTabLook::Closed,
        "a closed Browser closes the sign-in page too"
    );
    assert_eq!(
        look_for_oauth_tab(&serde_json::json!({}), "host-tab-signin"),
        OAuthTabLook::Unknown
    );
}

/// Row 1379: closing the sign-in tab ends the wait, after a second look confirms it.
#[tokio::test]
async fn closing_the_sign_in_tab_ends_the_wait() {
    let (_notify, mut rx) = awaiting_flow();
    let (looks, look) = scripted_looks(vec![
        OAuthTabLook::Open { signal: Some(1) },
        OAuthTabLook::Closed,
        OAuthTabLook::Closed,
    ]);
    let parked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let parks = Arc::clone(&parked);
    let ended = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_oauth_flow_end_or_tab_closed(&mut rx, look, move |after| {
            parks.lock().unwrap().push(after);
            std::future::ready(())
        }),
    )
    .await
    .expect("a closed tab ends the wait");
    assert!(ended.is_none(), "the wait reports the closed tab");
    assert_eq!(looks.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert_eq!(*parked.lock().unwrap(), vec![Some(1), None]);
}

/// Row 1379: one look that misses the tab, or a Browser that cannot be read, ends nothing.
#[tokio::test]
async fn a_single_missed_look_or_an_unreadable_browser_keeps_the_sign_in() {
    let (notify, mut rx) = awaiting_flow();
    let (looks, look) = scripted_looks(vec![
        OAuthTabLook::Closed,
        OAuthTabLook::Open { signal: None },
        OAuthTabLook::Closed,
        OAuthTabLook::Unknown,
    ]);
    let counted = Arc::clone(&looks);
    let waiting = tokio::spawn(async move {
        wait_for_oauth_flow_end_or_tab_closed(&mut rx, look, |_| {
            tokio::time::sleep(Duration::from_millis(5))
        })
        .await
    });
    while counted.load(std::sync::atomic::Ordering::SeqCst) < 20 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(!waiting.is_finished(), "the sign-in is still waiting");
    notify.send_modify(|snap| snap.state = OAuthFlowState::Completed);
    let ended = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the completed flow ends the wait")
        .unwrap();
    assert_eq!(
        ended.map(|snap| snap.state),
        Some(OAuthFlowState::Completed)
    );
}

/// Row 1379: a sign-in that finishes while its tab is open ends the wait with its outcome,
/// even while the watch is parked on the Browser.
#[tokio::test]
async fn a_completed_sign_in_ends_the_wait_while_the_tab_is_open() {
    let (notify, mut rx) = awaiting_flow();
    let (_looks, look) = scripted_looks(vec![OAuthTabLook::Open { signal: Some(4) }]);
    let waiting = tokio::spawn(async move {
        wait_for_oauth_flow_end_or_tab_closed(&mut rx, look, |_| std::future::pending::<()>()).await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!waiting.is_finished());
    notify.send_modify(|snap| snap.state = OAuthFlowState::Completed);
    let ended = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("completion wakes a parked watch")
        .unwrap();
    assert_eq!(
        ended.map(|snap| snap.state),
        Some(OAuthFlowState::Completed)
    );
}

/// Row 1379: a flow that ended while the tab closed keeps its own outcome.
#[tokio::test]
async fn a_flow_that_ended_as_its_tab_closed_keeps_its_outcome() {
    let (notify, mut rx) = awaiting_flow();
    let mut first = true;
    let look = move || {
        if first {
            first = false;
        } else {
            notify.send_modify(|snap| snap.state = OAuthFlowState::Completed);
        }
        std::future::ready(OAuthTabLook::Closed)
    };
    let ended = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_oauth_flow_end_or_tab_closed(&mut rx, look, |_| std::future::ready(())),
    )
    .await
    .unwrap();
    assert_eq!(
        ended.map(|snap| snap.state),
        Some(OAuthFlowState::Completed)
    );
}

/// Row 1379: the watch reads the sign-in tab from the person's Browser; a Browser the person
/// stopped closed the page, one that cannot be read for another reason is no answer.
#[tokio::test]
async fn the_sign_in_tab_look_reads_the_browser_and_a_stopped_browser_closes_it() {
    let worktree = crate::test_support::TestWorktree::new("oauth-r1379-look");
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = crate::DaemonApp::bootstrap(config).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        2,
    );
    let state = router.runtime_state().clone();
    let user =
        state.provider_account_authority_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID);
    let root = worktree.path().join("browser");
    std::fs::create_dir_all(&root).unwrap();

    state.install_unstarted_kernel_browser_fixture(&user, &root);
    assert_eq!(
        state.look_at_oauth_tab(&user, "host-tab-fixture").await,
        OAuthTabLook::Unknown,
        "a Browser that is not running and was not stopped is no answer"
    );

    state
        .kernel_browser_operation(
            &user,
            None,
            "host.browser",
            serde_json::json!({"op": "start"}),
        )
        .await
        .unwrap();
    assert!(matches!(
        state.look_at_oauth_tab(&user, "host-tab-fixture").await,
        OAuthTabLook::Open { .. }
    ));
    assert_eq!(
        state.look_at_oauth_tab(&user, "host-tab-signin").await,
        OAuthTabLook::Closed
    );

    state
        .kernel_browser_operation(
            &user,
            None,
            "host.browser",
            serde_json::json!({"op": "stop"}),
        )
        .await
        .unwrap();
    assert_eq!(
        state.look_at_oauth_tab(&user, "host-tab-fixture").await,
        OAuthTabLook::Closed,
        "a Browser the person stopped closed the sign-in page"
    );
}

struct ClientConfiguredVault;
impl OAuthVaultFlowStore for ClientConfiguredVault {
    fn load_client_config(
        &self,
        _vault_key: &str,
    ) -> Result<Option<crate::runtime::app_oauth::OAuthClientVaultConfig>, OAuthError> {
        Ok(Some(crate::runtime::app_oauth::OAuthClientVaultConfig {
            client_id: "row1379-test-client".into(),
            client_secret: None,
        }))
    }
    fn store_oauth_credential(
        &self,
        _credential_id: &str,
        _allowed_hosts: &[String],
        _username: Option<&str>,
        _credential: &crate::runtime::app_oauth::StoredOAuthCredential,
    ) -> Result<(), OAuthError> {
        Ok(())
    }
}

/// Row 1379 (mobian cell 2): the person closes Google's sign-in tab while Mail waits.
/// (a) Mail's add ends as `cancelled`, as if Cancel sign-in was tapped;
/// (b) the screen goes back to Mail, the App that asked for the sign-in, not to whatever App
/// was open before the Browser (Files on the phone). While the tab is open nothing happens.
#[tokio::test]
async fn closing_the_sign_in_tab_cancels_the_add_and_returns_to_the_app_that_asked() {
    let worktree = crate::test_support::TestWorktree::new("oauth-r1379-close");
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = crate::DaemonApp::bootstrap(config).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        2,
    );
    let state = router.runtime_state().clone();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID.to_owned();
    let user = state.provider_account_authority_owner_user_id(&owner);

    // The person's Browser: the sign-in tab is listed until the file `closed` exists.
    let root = worktree.path().join("browser");
    std::fs::create_dir_all(&root).unwrap();
    let script = root.join("r1379-controller.sh");
    std::fs::write(&script, r##"set -eu
while IFS= read -r request; do
 printf '%s\n' "$request" >> "$1/requests.log"
 id=${request#*:}; id=${id%%,*}
 if test -e "$1/closed"; then tabs='[{"tab_id":"host-tab-files","document_id":"d0"}]'; else tabs='[{"tab_id":"host-tab-files","document_id":"d0"},{"tab_id":"host-tab-signin","document_id":"d1"}]'; fi
 case "$request" in
  *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
  *'"method":"host.revoke_subscriptions"'*|*'"method":"host.downloads.cleanup"'*|*'"method":"host.protect"'*|*'"method":"host.computer.retire"'*|*'"method":"host.browser.retire_input"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
  *'"op":"state_signal"'*) sleep 0.05; printf '{"id":%s,"ok":true,"result":{"signal":1}}\n' "$id" ;;
  *'"op":"open"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"host-tab-signin","tabs":%s}}\n' "$id" "$tabs" ;;
  *'"op":"close"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s}}\n' "$id" "$tabs" ;;
  *'"op":"popup_region"'*) printf '{"id":%s,"ok":true,"result":{"state":"unavailable","reason":"Browser restarted"}}\n' "$id" ;;
  *'"op":"start"'*|*'"op":"state"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s,"_state_signal":1}}\n' "$id" "$tabs" ;;
  *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
 esac
done
"##).unwrap();
    state
        .owned
        .kernel_browser_host
        .install_fixture_backend(&user, &script, &root);
    state
        .owned
        .kernel_browser_host
        .protected_request(
            &user,
            None,
            "host.browser",
            serde_json::json!({"op":"start"}),
            serde_json::json!({"unknown":false,"values":[],"targets":[]}),
        )
        .unwrap();

    // The phone's screen: it answers every UI action and records them.
    let client = UiClient {
        id: "phone-client-r1379".into(),
        person: owner.clone(),
    };
    let mut stream = state
        .ui_surfaces
        .open_stream("sub-r1379-close", &client, "pub-key-1")
        .expect("open ui surface stream");
    let registrations: Vec<_> = crate::runtime::ui_surface::catalogue()
        .iter()
        .filter(|a| a.name == "app.open" || a.name == "app.open_installed")
        .cloned()
        .collect();
    state
        .ui_surfaces
        .register(
            &client,
            crate::local::RegisterUiSurfaceRequest {
                subscription_request_id: "sub-r1379-close".into(),
                name: "Phone".into(),
                kind: crate::local::UiSurfaceKind::Phone,
                registrations,
                state: serde_json::json!({ "focused_at_ms": 100 }),
                resume_surface_id: None,
            },
        )
        .expect("register phone ui surface");
    let seen = Arc::new(std::sync::Mutex::new(
        Vec::<(String, serde_json::Value)>::new(),
    ));
    let recorded = Arc::clone(&seen);
    let surfaces = state.ui_surfaces.clone();
    let answering = client.clone();
    let responder = tokio::spawn(async move {
        while let Some(event) = stream.events.recv().await {
            if let crate::transport::kernel_protocol::KernelEvent::UiActionRequested {
                call_id,
                action,
                input,
                ..
            } = event
            {
                recorded.lock().unwrap().push((action, input));
                let _ = surfaces.answer(
                    &answering,
                    crate::local::AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(serde_json::json!({ "opened": true })),
                        code: None,
                        message: None,
                    },
                );
            }
        }
    });

    let flows = state.app_control().oauth_flows();
    let started = flows
        .start_flow(
            crate::runtime::app_oauth::StartOAuthFlowParams {
                owner: owner.clone(),
                installation_id: "app_374e367c".into(),
                provider_id: "google".into(),
                vault_credential_id: "mail-oauth-google-r1379".into(),
                scopes: vec!["https://mail.google.com/".into()],
                allowed_hosts: vec!["imap.gmail.com".into()],
                login_hint: Some("miguel@gmail.com".into()),
                callback_timeout: Some(Duration::from_secs(300)),
            },
            Arc::new(ClientConfiguredVault),
        )
        .await
        .expect("the sign-in starts");
    let mut spec = sample_oauth_spec(Some(client.clone()));
    spec.owner = owner.clone();
    spec.flow_id = started.flow_id.clone();
    spec.authorization_url = started.authorization_url.clone();
    let presenting = {
        let state = state.clone();
        tokio::spawn(async move { state.run_app_oauth_presentation(spec).await })
    };

    // Browser comes forward with the page; while the tab stays open, the add keeps waiting.
    tokio::time::timeout(Duration::from_secs(10), async {
        while seen.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Browser is brought forward");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(
        flows.get_flow(&owner, &started.flow_id).unwrap().state,
        OAuthFlowState::AwaitingCallback,
        "an open sign-in tab keeps the add waiting"
    );
    assert_eq!(
        seen.lock().unwrap().clone(),
        vec![(
            "app.open".to_owned(),
            serde_json::json!({ "app": "browser" })
        )]
    );

    // The person closes the sign-in tab.
    std::fs::write(root.join("closed"), "closed\n").unwrap();
    tokio::time::timeout(Duration::from_secs(15), presenting)
        .await
        .expect("closing the sign-in tab ends the sign-in")
        .unwrap();

    // (a) The add ends as a cancel: Mail shows its cancelled state, as after Cancel sign-in.
    let ended = flows.get_flow(&owner, &started.flow_id).unwrap();
    assert_eq!(ended.state, OAuthFlowState::Failed);
    assert_eq!(ended.error_code.as_deref(), Some("cancelled"));
    // (b) The screen goes back to Mail (its installation on this machine), not the previous App.
    let daemon_id = state.owned.config_projection.snapshot().daemon_id;
    assert_eq!(
        seen.lock().unwrap().clone(),
        vec![
            (
                "app.open".to_owned(),
                serde_json::json!({ "app": "browser" })
            ),
            (
                "app.open_installed".to_owned(),
                serde_json::json!({ "app": "app_374e367c", "machine": daemon_id }),
            ),
        ]
    );
    // The tab is already gone: the kernel does not try to close it (that would restart a stopped Browser).
    let requests = std::fs::read_to_string(root.join("requests.log")).unwrap();
    assert!(
        !requests.contains(r#""op":"close""#),
        "no close for a tab that is gone"
    );
    responder.abort();
}

#[test]
fn oauth_return_to_calling_app_skips_abandoned_callback_timeout() {
    let base_snapshot = |state: OAuthFlowState, error_code: Option<&str>| OAuthFlowSnapshot {
        flow_id: "oauth-r1379".into(),
        installation_id: "app_374e367c".into(),
        provider_id: "google".into(),
        state,
        authorization_url: String::new(),
        redirect_uri: String::new(),
        vault_credential_id: None,
        error_code: error_code.map(str::to_owned),
        error_message: None,
        binding_status: None,
        bound_account: None,
    };

    assert!(should_return_to_calling_app(&base_snapshot(
        OAuthFlowState::Completed,
        None,
    )));
    assert!(should_return_to_calling_app(&base_snapshot(
        OAuthFlowState::Failed,
        Some(OAuthErrorCode::AccessDenied.as_str()),
    )));
    assert!(!should_return_to_calling_app(&base_snapshot(
        OAuthFlowState::Failed,
        Some(OAuthErrorCode::CallbackTimeout.as_str()),
    )));
    assert!(!should_return_to_calling_app(&base_snapshot(
        OAuthFlowState::AwaitingCallback,
        None,
    )));
}

/// Row 1457: cancelling OAuth sign-in closes the opened Browser tab cleanly by supplying the
/// browser's generation on `host.browser` `close` (without generation, `kernel-browser-host`
/// rejects `close` with `stale_epoch` and leaves the Google OAuth tab open).
#[tokio::test]
async fn row_1457_oauth_cleanup_closes_browser_tab_with_generation() {
    let worktree = crate::test_support::TestWorktree::new("oauth-r1457");
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = crate::DaemonApp::bootstrap(config).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        2,
    );
    let state = router.runtime_state().clone();
    let log = worktree.path().join("browser-requests.ndjson");
    let script = worktree.path().join("oauth-browser-fixture.sh");
    let fixture = format!(
        r#"#!/bin/sh
LOG={log}
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$LOG"
  id=${{line#*:}}
  id=${{id%%,*}}
  case "$line" in
    *'"method":"health"'*)
      printf '{{"id":%s,"ok":true,"result":{{"state":"ready","process_id":%s,"diagnostic_code":null}}}}\n' "$id" "$$"
      ;;
    *'"method":"shutdown"'*)
      printf '{{"id":%s,"ok":true,"result":{{"state":"stopped","process_id":null,"diagnostic_code":null}}}}\n' "$id"
      exit 0
      ;;
    *'"method":"host.protect"'*|*'"method":"host.revoke_subscriptions"'*|*'"method":"host.downloads.cleanup"'*|*'"method":"host.computer.retire"'*|*'"method":"host.browser.retire_input"'*)
      printf '{{"id":%s,"ok":true,"result":{{}}}}\n' "$id"
      ;;
    *'"release":true'*)
      printf '{{"id":%s,"ok":true,"result":{{"released":true}}}}\n' "$id"
      ;;
    *'"op":"open"'*)
      printf '{{"id":%s,"ok":true,"result":{{"generation":7,"tab_id":"oauth-tab-1","tabs":[{{"tab_id":"oauth-tab-1","document_id":"doc-oauth-1","url":"https://accounts.google.com/o/oauth2/v2/auth"}}]}}}}\n' "$id"
      ;;
    *'"op":"close"'*'"generation":7'*|*'"generation":7'*'"op":"close"'*)
      printf '{{"id":%s,"ok":true,"result":{{"generation":7,"tabs":[]}}}}\n' "$id"
      ;;
    *'"op":"close"'*)
      printf '{{"id":%s,"ok":false,"error":{{"code":"stale_epoch","message":"generation required"}}}}\n' "$id"
      ;;
    *'"op":"state"'*)
      printf '{{"id":%s,"ok":true,"result":{{"generation":7,"tabs":[{{"tab_id":"oauth-tab-1","document_id":"doc-oauth-1"}}]}}}}\n' "$id"
      ;;
    *)
      printf '{{"id":%s,"ok":true,"result":{{"generation":7,"tabs":[]}}}}\n' "$id"
      ;;
  esac
done
"#,
        log = serde_json::to_string(&log.display().to_string()).unwrap()
    );
    std::fs::write(&script, fixture).unwrap();
    let user =
        state.provider_account_authority_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID);
    state
        .owned
        .kernel_browser_host
        .install_fixture_backend(&user, &script, worktree.path());
    state
        .owned
        .kernel_browser_host
        .protected_request(
            &user,
            None,
            "host.browser",
            serde_json::json!({"op": "start"}),
            serde_json::json!({"values": [], "targets": [], "unknown": false}),
        )
        .unwrap();

    let opened = state
        .open_oauth_browser_tab(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "https://accounts.google.com/o/oauth2/v2/auth",
        )
        .await
        .expect("open_oauth_browser_tab returns opened tab");
    state
        .cleanup_oauth_browser_tab(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "app-oauth-consent-r1457",
            &opened,
        )
        .await;

    let raw = std::fs::read_to_string(&log).expect("fixture log written");
    let close_reqs: Vec<serde_json::Value> = raw
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|v| v["params"]["op"] == "close")
        .collect();
    assert!(
            close_reqs.iter().any(|req| {
                req["params"]["tab_id"] == "oauth-tab-1" && req["params"]["generation"] == 7
            }),
            "close request must carry browser generation 7 so kernel-browser-host closes the OAuth tab; saw: {close_reqs:?}"
        );
}

/// Row 2493: when Mail sign-in opens Google's OAuth page while the phone is locked (no UI surface
/// registered yet), unlocking the phone and registering its UI surface brings that exact sign-in
/// tab forward ONCE, never again on a later lock/unlock, and closing the tab returns to Mail.
#[tokio::test]
async fn row_2493_oauth_opened_while_phone_locked_shows_browser_tab_once_after_unlock() {
    let worktree = crate::test_support::TestWorktree::new("oauth-r2493");
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = crate::DaemonApp::bootstrap(config).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        2,
    );
    let state = router.runtime_state().clone();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID.to_owned();
    let user = state.provider_account_authority_owner_user_id(&owner);

    let root = worktree.path().join("browser");
    std::fs::create_dir_all(&root).unwrap();
    let script = root.join("r2493-controller.sh");
    std::fs::write(&script, r#"set -eu
root=$1
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 tabs='[{"tab_id":"oauth-tab-r2493","document_id":"doc-r2493","url":"https://accounts.google.com/o/oauth2/v2/auth"}]'
 [ -f "$root/closed" ] && tabs='[]'
 case "$request" in
  *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
  *'"method":"host.protect"'*|*'"method":"host.revoke_subscriptions"'*|*'"method":"host.downloads.cleanup"'*|*'"method":"host.computer.retire"'*|*'"method":"host.browser.retire_input"'*)
   printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
  *'"op":"open"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"oauth-tab-r2493","tabs":%s}}\n' "$id" "$tabs" ;;
  *'"op":"close"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[]}}\n' "$id" ;;
  *'"op":"popup_region"'*) printf '{"id":%s,"ok":true,"result":{"state":"unavailable","reason":"Browser restarted"}}\n' "$id" ;;
  *'"op":"start"'*|*'"op":"state"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s,"_state_signal":1}}\n' "$id" "$tabs" ;;
  *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  *) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 esac
done
"#).unwrap();
    state
        .owned
        .kernel_browser_host
        .install_fixture_backend(&user, &script, &root);
    state
        .owned
        .kernel_browser_host
        .protected_request(
            &user,
            None,
            "host.browser",
            serde_json::json!({"op": "start"}),
            serde_json::json!({"unknown": false, "values": [], "targets": []}),
        )
        .unwrap();

    // Phone starts locked: no UI surface is registered when the assistant starts Mail OAuth.
    state.device_services().set_shell_lock_for_test(true);

    let flows = state.app_control().oauth_flows();
    let started = flows
        .start_flow(
            crate::runtime::app_oauth::StartOAuthFlowParams {
                owner: owner.clone(),
                installation_id: "app_374e367c".into(),
                provider_id: "google".into(),
                vault_credential_id: "mail-oauth-google-r2493".into(),
                scopes: vec!["https://mail.google.com/".into()],
                allowed_hosts: vec!["imap.gmail.com".into()],
                login_hint: Some("miguel@gmail.com".into()),
                callback_timeout: Some(Duration::from_secs(300)),
            },
            Arc::new(ClientConfiguredVault),
        )
        .await
        .expect("OAuth flow starts");

    let client = UiClient {
        id: "phone-client-r2493".into(),
        person: owner.clone(),
    };
    let mut spec = sample_oauth_spec(Some(client.clone()));
    spec.owner = owner.clone();
    spec.flow_id = started.flow_id.clone();
    spec.authorization_url = started.authorization_url.clone();
    let presenting = {
        let state = state.clone();
        tokio::spawn(async move { state.run_app_oauth_presentation(spec).await })
    };

    // Let presentation open the OAuth tab while the phone is locked (no UI surface yet).
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        flows.get_flow(&owner, &started.flow_id).unwrap().state,
        OAuthFlowState::AwaitingCallback,
        "OAuth flow stays waiting while phone is locked"
    );

    // Person unlocks the phone -> phone's UI surface registers (with browser.tab_show + app.open + app.open_installed).
    state.device_services().set_shell_lock_for_test(false);
    let registrations: Vec<_> = crate::runtime::ui_surface::catalogue()
        .iter()
        .filter(|a| {
            matches!(
                a.name.as_str(),
                "browser.tab_show" | "app.open" | "app.open_installed"
            )
        })
        .cloned()
        .collect();
    let mut stream1 = state
        .ui_surfaces
        .open_stream("sub-r2493-1", &client, "pub-key-1")
        .expect("open phone ui surface stream 1");
    let surface1 = state
        .ui_surfaces
        .register(
            &client,
            crate::local::RegisterUiSurfaceRequest {
                subscription_request_id: "sub-r2493-1".into(),
                name: "Phone".into(),
                kind: crate::local::UiSurfaceKind::Phone,
                registrations: registrations.clone(),
                state: serde_json::json!({ "focused_at_ms": 100 }),
                resume_surface_id: None,
            },
        )
        .expect("register phone ui surface 1");

    let seen = Arc::new(std::sync::Mutex::new(
        Vec::<(String, serde_json::Value)>::new(),
    ));
    let first_event = tokio::time::timeout(Duration::from_secs(5), stream1.events.recv())
        .await
        .expect("unlocking phone must front the OAuth Browser tab promptly")
        .expect("ui surface stream receives action");
    match first_event {
        crate::transport::kernel_protocol::KernelEvent::UiActionRequested {
            call_id,
            action,
            input,
            ..
        } => {
            seen.lock().unwrap().push((action, input));
            state
                .ui_surfaces
                .answer(
                    &client,
                    crate::local::AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(serde_json::json!({ "opened": "browser" })),
                        code: None,
                        message: None,
                    },
                )
                .expect("answer browser show");
        }
        other => panic!("expected UiActionRequested on unlock, got {other:?}"),
    }

    let daemon_id = state.owned.config_projection.snapshot().daemon_id;
    assert_eq!(
        seen.lock().unwrap().clone(),
        vec![(
            "browser.tab_show".to_owned(),
            serde_json::json!({ "tab_id": "oauth-tab-r2493", "machine": daemon_id }),
        )],
        "unlock must show the exact OAuth Browser tab once"
    );

    // Re-locking and unlocking a second time while the tab is still open must NOT front Browser again.
    state
        .ui_surfaces
        .unregister(&client, &surface1)
        .expect("unregister 1");
    drop(stream1);
    let mut stream2 = state
        .ui_surfaces
        .open_stream("sub-r2493-2", &client, "pub-key-1")
        .expect("open phone ui surface stream 2");
    state
        .ui_surfaces
        .register(
            &client,
            crate::local::RegisterUiSurfaceRequest {
                subscription_request_id: "sub-r2493-2".into(),
                name: "Phone".into(),
                kind: crate::local::UiSurfaceKind::Phone,
                registrations,
                state: serde_json::json!({ "focused_at_ms": 200 }),
                resume_surface_id: None,
            },
        )
        .expect("register phone ui surface 2");
    assert!(
        tokio::time::timeout(Duration::from_millis(500), stream2.events.recv())
            .await
            .is_err(),
        "a second unlock must not steal focus to Browser again"
    );

    // Closing the sign-in tab cancels the flow and returns focus to Mail.
    let recorded = Arc::clone(&seen);
    let surfaces = state.ui_surfaces.clone();
    let answering = client.clone();
    let responder = tokio::spawn(async move {
        while let Some(event) = stream2.events.recv().await {
            if let crate::transport::kernel_protocol::KernelEvent::UiActionRequested {
                call_id,
                action,
                input,
                ..
            } = event
            {
                recorded.lock().unwrap().push((action, input));
                let _ = surfaces.answer(
                    &answering,
                    crate::local::AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(serde_json::json!({ "opened": true })),
                        code: None,
                        message: None,
                    },
                );
            }
        }
    });
    std::fs::write(root.join("closed"), "closed\n").unwrap();
    tokio::time::timeout(Duration::from_secs(15), presenting)
        .await
        .expect("closing tab ends OAuth flow")
        .unwrap();
    responder.abort();
    assert_eq!(
        flows.get_flow(&owner, &started.flow_id).unwrap().state,
        OAuthFlowState::Failed
    );
    assert_eq!(
        seen.lock().unwrap().clone(),
        vec![
            (
                "browser.tab_show".to_owned(),
                serde_json::json!({ "tab_id": "oauth-tab-r2493", "machine": daemon_id }),
            ),
            (
                "app.open_installed".to_owned(),
                serde_json::json!({ "app": "app_374e367c", "machine": daemon_id }),
            ),
        ]
    );
}

/// Row 2493 review P2s:
/// (1) When an OAuth flow ends while the phone remains locked, presentation exits promptly and
///     closes the OAuth tab instead of hanging on unlock.
/// (2) When the phone screen is locked, a live remote Desktop client still fronts Browser at once.
#[tokio::test]
async fn row_2493_oauth_cancelled_while_locked_ends_promptly_and_remote_client_fronts_while_phone_locked(
) {
    let worktree = crate::test_support::TestWorktree::new("oauth-r2493-p2");
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = crate::DaemonApp::bootstrap(config).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        2,
    );
    let state = router.runtime_state().clone();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID.to_owned();
    let user = state.provider_account_authority_owner_user_id(&owner);

    let root = worktree.path().join("browser");
    std::fs::create_dir_all(&root).unwrap();
    let script = root.join("r2493-p2-controller.sh");
    std::fs::write(&script, r#"set -eu
root=$1
while IFS= read -r request; do
 printf '%s\n' "$request" >> "$root/requests.log"
 id=${request#*:}; id=${id%%,*}
 tabs='[{"tab_id":"oauth-tab-p2","document_id":"doc-p2","url":"https://accounts.google.com/o/oauth2/v2/auth"}]'
 case "$request" in
  *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
  *'"method":"host.protect"'*|*'"method":"host.revoke_subscriptions"'*|*'"method":"host.downloads.cleanup"'*|*'"method":"host.computer.retire"'*|*'"method":"host.browser.retire_input"'*)
   printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
  *'"op":"open"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"oauth-tab-p2","tabs":%s}}\n' "$id" "$tabs" ;;
  *'"op":"close"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[]}}\n' "$id" ;;
  *'"op":"popup_region"'*) printf '{"id":%s,"ok":true,"result":{"state":"unavailable","reason":"Browser restarted"}}\n' "$id" ;;
  *'"op":"start"'*|*'"op":"state"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s,"_state_signal":1}}\n' "$id" "$tabs" ;;
  *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  *) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 esac
done
"#).unwrap();
    state
        .owned
        .kernel_browser_host
        .install_fixture_backend(&user, &script, &root);
    state
        .owned
        .kernel_browser_host
        .protected_request(
            &user,
            None,
            "host.browser",
            serde_json::json!({"op": "start"}),
            serde_json::json!({"unknown": false, "values": [], "targets": []}),
        )
        .unwrap();

    // Part 1: Phone stays locked; flow is cancelled while locked -> must exit & close tab promptly.
    state.device_services().set_shell_lock_for_test(true);
    let flows = state.app_control().oauth_flows();
    let started1 = flows
        .start_flow(
            crate::runtime::app_oauth::StartOAuthFlowParams {
                owner: owner.clone(),
                installation_id: "app_374e367c".into(),
                provider_id: "google".into(),
                vault_credential_id: "mail-oauth-google-r2493-p2a".into(),
                scopes: vec!["https://mail.google.com/".into()],
                allowed_hosts: vec!["imap.gmail.com".into()],
                login_hint: Some("miguel@gmail.com".into()),
                callback_timeout: Some(Duration::from_secs(300)),
            },
            Arc::new(ClientConfiguredVault),
        )
        .await
        .expect("OAuth flow 1 starts");
    let mut spec1 = sample_oauth_spec(None);
    spec1.owner = owner.clone();
    spec1.flow_id = started1.flow_id.clone();
    spec1.authorization_url = started1.authorization_url.clone();
    let presenting1 = {
        let state = state.clone();
        tokio::spawn(async move { state.run_app_oauth_presentation(spec1).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    flows.cancel_flow(&owner, &started1.flow_id);
    tokio::time::timeout(Duration::from_secs(5), presenting1)
        .await
        .expect("cancelling OAuth while phone stays locked must exit promptly without hanging")
        .unwrap();
    let requests = std::fs::read_to_string(root.join("requests.log")).unwrap();
    assert!(
        requests.contains(r#""op":"close""#),
        "cancelling while locked must still clean up the OAuth browser tab"
    );

    // Part 2: Phone screen is still locked, but a remote Desktop UI surface is live ->
    // OAuth started from that remote Desktop must front Browser on it immediately.
    let desktop = UiClient {
        id: "desktop-remote-r2493".into(),
        person: owner.clone(),
    };
    let registrations: Vec<_> = crate::runtime::ui_surface::catalogue()
        .iter()
        .filter(|a| {
            matches!(
                a.name.as_str(),
                "browser.tab_show" | "app.open" | "app.open_installed"
            )
        })
        .cloned()
        .collect();
    let mut desktop_stream = state
        .ui_surfaces
        .open_stream("sub-desktop-r2493", &desktop, "pub-key-desktop")
        .expect("open remote desktop stream");
    state
        .ui_surfaces
        .register(
            &desktop,
            crate::local::RegisterUiSurfaceRequest {
                subscription_request_id: "sub-desktop-r2493".into(),
                name: "Mac".into(),
                kind: crate::local::UiSurfaceKind::Desktop,
                registrations,
                state: serde_json::json!({ "focused_at_ms": 100 }),
                resume_surface_id: None,
            },
        )
        .expect("register remote desktop surface");

    let started2 = flows
        .start_flow(
            crate::runtime::app_oauth::StartOAuthFlowParams {
                owner: owner.clone(),
                installation_id: "app_374e367c".into(),
                provider_id: "google".into(),
                vault_credential_id: "mail-oauth-google-r2493-p2b".into(),
                scopes: vec!["https://mail.google.com/".into()],
                allowed_hosts: vec!["imap.gmail.com".into()],
                login_hint: Some("miguel@gmail.com".into()),
                callback_timeout: Some(Duration::from_secs(300)),
            },
            Arc::new(ClientConfiguredVault),
        )
        .await
        .expect("OAuth flow 2 starts");
    let mut spec2 = sample_oauth_spec(Some(desktop.clone()));
    spec2.owner = owner.clone();
    spec2.flow_id = started2.flow_id.clone();
    spec2.authorization_url = started2.authorization_url.clone();
    let presenting2 = {
        let state = state.clone();
        tokio::spawn(async move { state.run_app_oauth_presentation(spec2).await })
    };

    let event = tokio::time::timeout(Duration::from_secs(5), desktop_stream.events.recv())
        .await
        .expect("remote desktop must front OAuth Browser even while phone screen is locked")
        .expect("desktop stream receives action");
    match event {
        crate::transport::kernel_protocol::KernelEvent::UiActionRequested {
            call_id,
            action,
            input,
            ..
        } => {
            assert_eq!(action, "browser.tab_show");
            assert_eq!(input["tab_id"], "oauth-tab-p2");
            state
                .ui_surfaces
                .answer(
                    &desktop,
                    crate::local::AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(serde_json::json!({ "opened": "browser" })),
                        code: None,
                        message: None,
                    },
                )
                .expect("answer remote desktop browser show");
        }
        other => panic!("expected UiActionRequested on remote desktop, got {other:?}"),
    }
    flows.cancel_flow(&owner, &started2.flow_id);
    // Answer return_to_calling_app if sent on cancel, then await clean exit.
    let surfaces = state.ui_surfaces.clone();
    let answering = desktop.clone();
    let responder = tokio::spawn(async move {
        while let Some(ev) = desktop_stream.events.recv().await {
            if let crate::transport::kernel_protocol::KernelEvent::UiActionRequested {
                call_id,
                ..
            } = ev
            {
                let _ = surfaces.answer(
                    &answering,
                    crate::local::AnswerUiActionRequest {
                        call_id,
                        ok: true,
                        value: Some(serde_json::json!({ "opened": true })),
                        code: None,
                        message: None,
                    },
                );
            }
        }
    });
    tokio::time::timeout(Duration::from_secs(5), presenting2)
        .await
        .expect("remote OAuth presentation exits cleanly after cancel")
        .unwrap();
    responder.abort();
}
