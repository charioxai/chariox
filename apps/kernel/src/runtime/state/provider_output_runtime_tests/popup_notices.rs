// MP-08/MP-10: real authenticated tool dispatch and shared interaction resolution.
use super::*;

#[tokio::test]
async fn popup_accepts_acknowledgement_or_free_text_and_requires_a_browser_choice() {
    let workspace = crate::test_support::TestWorktree::new("popup-notice");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "dev-stub",
        "dev-stub",
        "default",
        "default",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "popup-notice-run",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "fixture-popup".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.set_runtime_mcp_auth_token(Some("fixture-popup-token".into()));
    run.mark_running();
    app.providers_mut().insert_run_for_test(run);
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    for choice_count in [0, 1, 2] {
        let mut choices = Vec::new();
        if choice_count > 0 {
            choices.push(serde_json::json!({"id":"ack", "label":"OK", "reply":"acknowledged"}));
        }
        if choice_count == 2 {
            choices.push(serde_json::json!({"id":"cancel", "label":"Cancel", "reply":"cancelled"}));
        }
        let call = runtime.dispatch_authenticated_runtime_tool_call(
            "fixture-popup-token",
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL_ALIAS,
            serde_json::json!({"message":"Fixture notice", "choices": choices}),
        );
        tokio::pin!(call);
        let interaction = tokio::select! {
            result = &mut call => panic!("notice must wait for human acknowledgement: {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let session = runtime.owned.session_store.get_session(session.id()).unwrap();
                    if let Some(interaction) = session.active_interactions().first() {
                        break interaction.clone();
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }) => result.expect("notice must enter the shared interaction store"),
        };
        let (choice_id, custom_reply, expected_reply) = if choice_count == 0 {
            assert_eq!(interaction.card_type(), "Question");
            assert_eq!(interaction.choices().len(), 1);
            assert_eq!(interaction.choices()[0].id(), "cancel");
            assert_eq!(interaction.custom_choice().unwrap().id(), "reply");
            ("reply", Some("typed answer"), "typed answer")
        } else {
            assert_eq!(
                interaction.choices().len(),
                2,
                "{choice_count} agent choice(s)"
            );
            ("ack", None, "acknowledged")
        };
        runtime
            .resolve_runtime_interaction(session.id(), interaction.id(), choice_id, custom_reply)
            .await
            .unwrap();
        let result = call.await.unwrap();
        assert!(result.ok);
        assert_eq!(result.payload["status"], "answered");
        assert_eq!(result.payload["choice_id"], choice_id);
        assert_eq!(result.payload["reply"], expected_reply);
        assert!(runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_interactions()
            .is_empty());
    }
    let empty = runtime
        .dispatch_authenticated_runtime_tool_call(
            "fixture-popup-token",
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL,
            serde_json::json!({
                "message": "Fixture notice",
                "choices": [],
                "view": {"browser_region": {"tab_id": "tab", "ref": "backend:42"}},
            }),
        )
        .await
        .unwrap_err();
    assert!(empty
        .to_string()
        .contains("projected browser card requires at least one choice"));
}
