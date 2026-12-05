use super::*;
use crate::local::*;

#[test]
fn user_app_view_protocol_443_shapes_and_hash() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let requests = serde_json::json!([
        {"OpenUserAppView":{"installation_id":"todo"}},
        {"ListUserAppViews":{}},
        {"CloseUserAppView":{"view_id":"v"}},
        {"GetUserAppViewFrontend":{"view_id":"v"}},
        {"CallUserAppView":{"view_id":"v","method":"echo","input":{"text":"hi"}}},
        {"SubscribeUserAppViews":{"after":4,"wait_ms":25000}},
        {"AnswerUserDomainInteraction":{"interaction_id":"decision","choice_id":"deny","passkey":null,"passkey_remember_minutes":null}}
    ]);
    for request in requests.as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), *request);
        let command =
            crate::runtime::command::KernelCommand::from_local_request("c", None, None, &parsed);
        assert_eq!(command.session_id, None);
    }
    let view = serde_json::json!({"view_id":"v","installation_id":"todo","generation":"7","origin":"https://app.a.invalid"});
    let frontend = serde_json::json!({"entry":"index.html","assets":[{"path":"index.html","content_type":"text/html","body_base64":"aGk="}],"content_security_policy":"default-src 'none'","iframe_sandbox":"allow-scripts"});
    let responses = serde_json::json!([
        {"UserAppViewOpened":{"view":view,"frontend":frontend}},
        {"UserAppViewsListed":{"views":[view]}},
        {"UserAppViewClosed":{"view_id":"v"}},
        {"UserAppViewFrontend":{"view":view,"frontend":frontend}},
        {"UserAppViewCallResult":{"result":{"ok":true},"error":null}},
        {"UserAppViewCallResult":{"result":null,"error":{"code":"APP_VIEW_STALE","message":"Reopen"}}},
        {"UserAppViewsChanged":{"cursor":5,"views":[view],"interactions":[]}},
        {"UserDomainInteractionAnswered":{"interaction_id":"decision"}}
    ]);
    for response in responses.as_array().unwrap() {
        let parsed: LocalDaemonResponse = serde_json::from_value(response.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *response);
    }
    let snapshot = serde_json::json!({"requests":requests,"responses":responses});
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "94efdbdd0e2f83938757217d9e55d99f205904757b66a20c2308a4536bf7d25f"
    );
    for request in requests.as_array().unwrap() {
        let mut forged = request.clone();
        forged.as_object_mut().unwrap().values_mut().next().unwrap()["owner_id"] =
            serde_json::json!("victim");
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
}

#[test]
fn detached_passkey_is_redacted_from_kernel_command_and_debug() {
    let request =
        LocalDaemonRequest::AnswerUserDomainInteraction(AnswerUserDomainInteractionRequest {
            interaction_id: "decision".into(),
            choice_id: "approve".into(),
            passkey: Some(ApprovalPasskey::new("synthetic-test-secret")),
            passkey_remember_minutes: None,
        });
    assert!(!format!("{request:?}").contains("synthetic-test-secret"));
    let command =
        crate::runtime::command::KernelCommand::from_local_request("c", None, None, &request);
    assert_eq!(
        command.payload["AnswerUserDomainInteraction"]["passkey"],
        "[redacted]"
    );
    assert!(!serde_json::to_string(&command)
        .unwrap()
        .contains("synthetic-test-secret"));
}

#[test]
fn user_app_view_protocol_443_kernel_browser_host_selection_snapshot() {
    use crate::runtime::browser_controller_app_view::BrowserAppViewRequest;
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::OpenUserAppView(OpenUserAppViewRequest {
        installation_id: "todo".into(),
        host: Some(UserAppViewHost::KernelBrowser),
    });
    let expected =
        serde_json::json!({"OpenUserAppView":{"installation_id":"todo","host":"kernel_browser"}});
    assert_eq!(serde_json::to_value(&request).unwrap(), expected);
    assert_eq!(
        serde_json::from_value::<LocalDaemonRequest>(expected.clone()).unwrap(),
        request
    );
    let view = UserAppView {
        view_id: "v".into(),
        installation_id: "todo".into(),
        generation: "7".into(),
        origin: "https://app.a.invalid".into(),
        browser: Some(UserAppViewBrowser {
            tab_id: "host-tab-t".into(),
            generation: 2,
        }),
    };
    let view = serde_json::to_value(view).unwrap();
    assert_eq!(
        view,
        serde_json::json!({"view_id":"v","installation_id":"todo","generation":"7","origin":"https://app.a.invalid","browser":{"tab_id":"host-tab-t","generation":2}})
    );
    let close = BrowserAppViewRequest::Close {
        target_id: "internal-target".into(),
    };
    assert_eq!(
        serde_json::to_value(&close).unwrap(),
        serde_json::json!({"op":"close","target_id":"internal-target"})
    );
    assert_eq!(close.method(), "browser.app.close");
    assert_eq!(
        close.params(),
        serde_json::json!({"target_id":"internal-target"})
    );
    let hosted_open = BrowserAppViewRequest::Open {
        projection: crate::runtime::browser_controller_app_view::AppViewProjection::Human,
        origin_label: "a".into(),
        installation_id: "todo".into(),
        instance_id: Some("v".into()),
        entry: "index.html".into(),
        assets: vec![],
        page: None,
    };
    let snapshot =
        serde_json::json!({"open":expected,"view":view,"close":close,"hosted_open":hosted_open});
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "19f81bf671f5dd1087609b81195b6ff580537600d88b4d1bdddd40833cba4019"
    );
    for host in [
        serde_json::json!("slice"),
        serde_json::json!({"controller":"forged"}),
    ] {
        assert!(serde_json::from_value::<LocalDaemonRequest>(
            serde_json::json!({"OpenUserAppView":{"installation_id":"todo","host":host}})
        )
        .is_err());
    }
}

#[test]
fn client_app_view_delivery_protocol_roundtrip() {
    for value in [
        serde_json::json!({"ClientAppView":{"Open":{"installation_id":"installed"}}}),
        serde_json::json!({"ClientAppView":{"Read":{"view_id":"v","offset":0,"max_bytes":65536}}}),
        serde_json::json!({"ClientAppView":{"Check":{"view_id":"v"}}}),
        serde_json::json!({"ClientAppView":{"Close":{"view_id":"v"}}}),
    ] {
        let parsed: LocalDaemonRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), value);
    }
}

#[test]
fn client_app_view_protocol_999_snapshot_and_hash() {
    let snapshot: serde_json::Value =
        serde_json::from_str(include_str!("client-app-view-999.json")).unwrap();
    assert_eq!(snapshot["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    assert_eq!(
        snapshot["relayPeer"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    for request in snapshot["requests"].as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *request);
        let mut forged = request.clone();
        let fields = forged["ClientAppView"]
            .as_object_mut()
            .unwrap()
            .values_mut()
            .next()
            .unwrap();
        fields["owner_id"] = serde_json::json!("foreign-owner");
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
    for response in snapshot["responses"].as_array().unwrap() {
        let parsed: LocalDaemonResponse = serde_json::from_value(response.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *response);
    }
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "fe857b64eced3d14bab6152f551f1540112fc94bd65c4799dd022351180c3d98"
    );
}

#[test]
fn app_view_handoff_protocol_1024_shapes_round_trip() {
    let requests = serde_json::json!([
        {"AppViewPrepareReady":{"installation_id":"todo","handoff_id":"handoff-1"}},
        {"AppViewPrepareReady":{"installation_id":"todo","handoff_id":"handoff-1","view_id":"v1","draft_ref":{"ref_id":"draft-1","total_bytes":128,"sha256":"0000000000000000000000000000000000000000000000000000000000000001","entity_id":"doc-1","base_revision":"rev-1"}}},
        {"GetAppViewOperation":{"installation_id":"todo","scope_id":"v1","generation":1,"operation_id":"op-1"}},
        {"CallUserAppView":{"view_id":"v1","method":"save","input":{"text":"hi"},"operation_id":"op-1","scope_id":"v1","prepare_save":true,"expected_state_revision":"rev-1"}}
    ]);
    for request in requests.as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), *request);
        let mut forged = request.clone();
        forged.as_object_mut().unwrap().values_mut().next().unwrap()["owner_id"] =
            serde_json::json!("foreign-owner");
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
    let responses = serde_json::json!([
        {"AppViewPrepareReadyAck":{"handoff_id":"handoff-1","remaining_views":0,"prepare_saves_closed":true}},
        {"AppViewOperation":{"receipt":{"state":{"kind":"committed","result":{"ok":true}}}}},
        {"UserAppViewsChanged":{"cursor":9,"views":[],"interactions":[],"handoffs":[{"kind":"prepare_update","installation_id":"todo","handoff_id":"handoff-1","from_generation":"1","next_generation":"2","deadline_ms":5000,"participants":["v1"]}]}}
    ]);
    for response in responses.as_array().unwrap() {
        let parsed: LocalDaemonResponse = serde_json::from_value(response.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), *response);
    }
}
