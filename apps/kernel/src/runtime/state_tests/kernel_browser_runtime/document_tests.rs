use super::*;
/// Pausing a Room display must reach the worker as a pause; resuming needs no worker call (the next capture does).
#[test]
fn mp08_a_parked_room_display_becomes_a_worker_park() {
    let park = |parked| KernelBrowserDisplayRequest::Park {
        subscription_id: "room-display".into(),
        generation: 3,
        parked,
        watch: true,
    };
    assert_eq!(
        park(true).room_control(),
        Some((&"room-display".to_owned(), 3, RoomDisplayCommand::Park {}))
    );
    assert!(park(false).room_control().is_none());
}
#[test]
fn md3_local_terminals_have_distinct_stable_browser_actors() {
    use crate::runtime::command::{KernelCommand, KernelCommandSource};
    use crate::runtime::router::CommandRouter;
    let app = crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let state = router.runtime_state();
        let request =
            crate::local::LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
                command: KernelBrowserCommand::State,
            });
        let context = |caller| {
            KernelCommand::from_local_request_with_caller(
                "same-retry-id",
                KernelCommandSource::LocalCli,
                caller,
                None,
                None,
                &request,
            )
        };
        let a = context(
            router
                .local_terminal_caller(KernelCommandSource::LocalCli, "kernel-connection-a")
                .await,
        );
        let b = context(
            router
                .local_terminal_caller(KernelCommandSource::LocalCli, "kernel-connection-b")
                .await,
        );
        let retry = context(
            router
                .local_terminal_caller(KernelCommandSource::LocalCli, "kernel-connection-a")
                .await,
        );
        let (user_a, actor_a) = state.kernel_browser_terminal_context(&a).unwrap();
        let (user_b, actor_b) = state.kernel_browser_terminal_context(&b).unwrap();
        assert_eq!(user_a, user_b, "MD-3: terminals share their user profile");
        assert_ne!(
            actor_a, actor_b,
            "MD-3: one terminal must not overwrite another observation or release takeover"
        );
        assert_eq!(
            state.kernel_browser_terminal_context(&retry).unwrap().1,
            actor_a,
            "MD-3: in-connection retry keeps its actor"
        );
        assert_ne!(
            a.caller, b.caller,
            "MD-3: caller-bound retry receipts must distinguish connections"
        );
        assert_eq!(a.caller, retry.caller);
    });
}

#[test]
fn mirror_and_display_requests_are_admitted_without_environment() {
    // MP-08/MP-11: a plain kernel serves the mirror and display; "0" is the kill switch.
    crate::test_support::isolated_env_test!();
    use crate::runtime::command::{KernelCommand, KernelCommandSource};
    use crate::runtime::router::CommandRouter;
    std::env::remove_var("CHARIOX_KERNEL_BROWSER_MIRROR");
    std::env::remove_var("CHARIOX_KERNEL_BROWSER_DISPLAY");
    std::env::set_var(
        "CHARIOX_KERNEL_BROWSER_SCRIPT",
        "/nonexistent/kernel-browser-host.mjs",
    );
    let app = crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let state = router.runtime_state();
        let request =
            crate::local::LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
                command: KernelBrowserCommand::State,
            });
        let caller = KernelCommand::from_local_request_with_caller(
            "gate-check",
            KernelCommandSource::LocalCli,
            router
                .local_terminal_caller(KernelCommandSource::LocalCli, "gate-connection")
                .await,
            None,
            None,
            &request,
        );
        let refusal = |command| {
            let (state, caller) = (&state, &caller);
            async move {
                state
                    .kernel_browser_terminal_request(caller, command)
                    .await
                    .err()
                    .map(|error| error.to_string())
                    .unwrap_or_default()
            }
        };
        let mirror = || KernelBrowserCommand::MirrorClose {
            subscription_id: "gate".into(),
            generation: 1,
        };
        let display = || KernelBrowserCommand::DisplayCapture {
            tab_id: "gate".into(),
            generation: 1,
        };
        for command in [mirror(), display()] {
            let error = refusal(command).await;
            assert!(!error.contains("disabled"), "default must admit: {error}");
        }
        std::env::set_var("CHARIOX_KERNEL_BROWSER_MIRROR", "0");
        std::env::set_var("CHARIOX_KERNEL_BROWSER_DISPLAY", "0");
        assert!(refusal(mirror()).await.contains("mirroring disabled"));
        assert!(refusal(display()).await.contains("display disabled"));
    });
}

#[test]
fn mcp_browser_command_errors_explain_safe_fields_without_reflecting_values() {
    // MP-08/MP-10/MP-11: the provider schema lists shared parameters, but
    // each strict command has its own required and accepted fields.
    for (arguments, reason) in [
        (
            serde_json::json!({"command":{"op":"open","url":"https://example.com","generation":1}}),
            "unexpected field generation",
        ),
        (
            serde_json::json!({"command":{"op":"navigate","url":"https://example.com","tab_id":"tab"}}),
            "missing required field generation",
        ),
        (
            serde_json::json!({"command":{"op":"PRIVATE_VALUE"}}),
            "unsupported operation or input kind",
        ),
        (
            serde_json::json!({"command":{"op":"open","url":2}}),
            "invalid parameter type",
        ),
        (
            serde_json::json!({"command":{"op":"open","url":"https://example.com","PRIVATE_FIELD":"PRIVATE_VALUE"}}),
            "unexpected parameter",
        ),
    ] {
        let error = browser_tool_params(arguments).unwrap_err().to_string();
        assert!(
            error.contains(reason),
            "MP-10: missing safe decode reason: {error}"
        );
        assert!(
            !error.contains("PRIVATE"),
            "MP-11: never reflect arbitrary parameters or values"
        );
    }
}

#[test]
fn mcp_upload_uses_the_document_bound_input_lane() {
    let arguments = serde_json::json!({"document_id":"doc","command":{
        "op":"input","tab_id":"tab","generation":1,
        "input":{"kind":"upload","target":"backend:7","path":"report.txt"}
    }});
    let params = browser_tool_params(arguments.clone()).unwrap();
    assert_eq!(params["input"]["kind"], "upload");
    assert_eq!(params["document_id"], "doc");
    assert_eq!(params["focused_agent"], true);
    for extra in ["_upload_roots", "_agent_input"] {
        let mut invalid = arguments.clone();
        invalid["command"][extra] = serde_json::json!(["/"]);
        assert!(browser_tool_params(invalid).is_err());
    }
    let mut invalid = arguments.clone();
    invalid.as_object_mut().unwrap().remove("document_id");
    assert!(browser_tool_params(invalid).is_err());
    let mut invalid = arguments;
    invalid["command"]["input"]["paths"] = serde_json::json!(["other.txt"]);
    assert!(browser_tool_params(invalid).is_err());
}

#[test]
fn browser_tool_params_cases() {
    {
        eprintln!(
            "case: mcp_input_requires_an_observed_document_without_changing_terminal_protocol"
        );
        let input = serde_json::json!({"command":{"op":"input","tab_id":"host-tab-a","generation":1,"input":{"kind":"click","x":1,"y":2}}});
        assert!(browser_tool_params(input.clone()).is_err());
        let mut observed = input;
        observed["document_id"] = serde_json::json!("observed-loader");
        let params = browser_tool_params(observed).unwrap();
        assert_eq!(params["document_id"], "observed-loader");
        assert_eq!(params["focused_agent"], true);
        assert!(browser_tool_params(serde_json::json!({"command":{"op":"state"}})).is_ok());
        assert!(serde_json::from_value::<crate::local::KernelBrowserRequest>(serde_json::json!({"command":{"op":"input","tab_id":"host-tab-a","generation":1,"document_id":"caller-cannot-inject-private-fields","input":{"kind":"click","x":1,"y":2}}})).is_err());
    }
    {
        eprintln!(
            "case: mcp_download_cancel_uses_an_observed_download_without_a_renderer_document"
        );
        let params = browser_tool_params(serde_json::json!({"command":{
            "op":"cancel_download","tab_id":"tab","generation":7,"download_id":"download-a"
        }}))
        .unwrap();
        assert_eq!(params["download_id"], "download-a");
        assert_eq!(params["focused_agent"], true);
        assert!(params.get("document_id").is_none());
        assert!(browser_tool_params(serde_json::json!({"command":{
            "op":"cancel_download","tab_id":"tab","generation":7
        }}))
        .is_err());
    }
    {
        eprintln!("case: provider_tools_cannot_open_a_live_stream");
        // Agents read with state, snapshot and screenshot; a stream is only for a person watching.
        for command in [
            serde_json::json!({"op":"subscribe","tab_id":"host-tab-a","generation":1}),
            serde_json::json!({"op":"poll","subscription_id":"stream","generation":1}),
            serde_json::json!({"op":"unsubscribe","subscription_id":"stream","generation":1}),
        ] {
            assert!(
                browser_tool_params(serde_json::json!({ "command": command })).is_err(),
                "an agent opened a live stream: {command}"
            );
        }
    }
    {
        eprintln!("case: mp11_provider_tools_cannot_suspend_or_resume_human_display_leases");
        for op in [
            "display_suspend",
            "display_resume",
            "display_park",
            "display_film",
        ] {
            assert!(browser_tool_params(serde_json::json!({"command":{
                "op":op,"subscription_id":"human-display","generation":7
            }}))
            .is_err());
        }
    }
}

#[test]
fn row_502_agent_browser_tool_admits_mute_and_rejects_invalid_shape() {
    let params = browser_tool_params(serde_json::json!({
        "command": {"op": "mute", "tab_id": "host-tab-a", "generation": 1, "muted": true}
    }))
    .expect("agent may mute a tab");
    assert_eq!(params["op"], "mute");
    assert_eq!(params["tab_id"], "host-tab-a");
    assert_eq!(params["muted"], true);
    assert!(
        browser_tool_params(serde_json::json!({
            "command": {"op": "mute", "tab_id": "host-tab-a", "generation": 1, "muted": "yes"}
        }))
        .is_err(),
        "non-boolean muted must be rejected"
    );
}

#[test]
fn an_agent_cannot_make_chrome_show_a_tab() {
    // Only a person changes the tab Chrome shows (protocol 986).
    let error = browser_tool_params(
        serde_json::json!({"command":{"op":"show_tab","tab_id":"t","generation":1}}),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("terminal display adapter required"),
        "{error}"
    );
}

#[test]
fn row_1373_callers_cannot_inject_person_tab_or_bring_to_front() {
    for bad in [
        serde_json::json!({"command":{"op":"open","url":"https://wikipedia.org","_bring_to_front":true}}),
        serde_json::json!({"command":{"op":"open","url":"https://wikipedia.org","_person_tab":true}}),
        serde_json::json!({"command":{"op":"navigate","tab_id":"t","generation":1,"url":"https://wikipedia.org","_bring_to_front":true}}),
    ] {
        assert!(
            browser_tool_params(bad.clone()).is_err(),
            "untrusted MCP arguments must not accept private kernel flags: {bad}"
        );
    }

    // Assistant open sets both `_person_tab` and `_bring_to_front`; navigate sets `_person_tab`
    // (and `KernelBrowserHost` promotes `_bring_to_front` only if the tab is person-scoped).
    let mut assistant_open = serde_json::json!({"op":"open","url":"https://wikipedia.org"});
    super::apply_assistant_browser_scope(&mut assistant_open, "open", true);
    assert_eq!(assistant_open["_person_tab"], true);
    assert_eq!(assistant_open["_bring_to_front"], true);

    let mut assistant_nav = serde_json::json!({"op":"navigate","tab_id":"t","generation":1,"url":"https://wikipedia.org"});
    super::apply_assistant_browser_scope(&mut assistant_nav, "navigate", true);
    assert_eq!(assistant_nav["_person_tab"], true);
    assert!(assistant_nav.get("_bring_to_front").is_none());

    // Regular Room agents never receive `_person_tab` or `_bring_to_front` (even if forged in params).
    let mut room_open = serde_json::json!({"op":"open","url":"https://docs.example","_person_tab":true,"_bring_to_front":true});
    super::apply_assistant_browser_scope(&mut room_open, "open", false);
    assert!(room_open.get("_person_tab").is_none());
    assert!(room_open.get("_bring_to_front").is_none());
}

#[test]
fn row_745_agents_cannot_list_or_sign_out_sites() {
    for command in [
        serde_json::json!({"op":"signed_in_sites"}),
        serde_json::json!({"op":"sign_out_site","site":"github.com"}),
    ] {
        let error = browser_tool_params(serde_json::json!({"command": command}))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("terminal display adapter required"),
            "{error}"
        );
    }
}

#[test]
fn row_745_sign_out_site_validates_hostnames() {
    assert!(super::validate_sign_out_site("github.com").is_ok());
    assert!(super::validate_sign_out_site("127.0.0.1").is_ok());
    assert!(super::validate_sign_out_site("localhost").is_ok());
    for bad in [
        "",
        "   ",
        "https://github.com",
        "github.com/login",
        "github.com?x=1",
        "a..b.com",
        "-bad.com",
        "bad host",
    ] {
        assert!(
            super::validate_sign_out_site(bad).is_err(),
            "expected invalid site: {bad}"
        );
    }
}
