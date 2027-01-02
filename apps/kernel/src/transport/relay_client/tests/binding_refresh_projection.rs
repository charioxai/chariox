//! Renewing a remote child's binding republishes its Room. The Room keeps listing its agents, so
//! a prompt to the child right after the renewal reaches it (seen after a worker's hot reload).
//! Real local relay, home and worker kernels with the supplementary managed-dev-stub provider.
use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;

#[test]
fn a_prompt_to_a_remote_child_right_after_its_binding_is_renewed_reaches_it() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack(
        "binding-refresh-projection",
        prompt_after_binding_renewal_async,
    );
}

async fn prompt_after_binding_renewal_async() {
    let _relay_guard = relay_client_test_guard().await;
    let _home_dir = RelayTestHome::new();
    let server = RelayServer::new(RelayConfig {
        host: "127.0.0.1".into(),
        port: 0,
        shared_token: Some("binding-refresh-projection".into()),
    });
    let listener = server.bind_listener().await.unwrap();
    let addr = listener.local_addr().unwrap();
    let registry = server.registry();
    let (relay_stop, relay_stop_rx) = oneshot::channel();
    let relay_task = tokio::spawn(async move {
        server
            .run_listener_until(listener, async {
                let _ = relay_stop_rx.await;
            })
            .await
            .unwrap();
    });
    let relay_url = format!("ws://{addr}");
    let mut worker_config = DaemonConfig::for_tests();
    worker_config.daemon_id = "binding-refresh-worker".into();
    worker_config.host_machine_id = "binding-refresh-machine".into();
    worker_config.relay_url = Some(relay_url.clone());
    worker_config.relay_token = Some("binding-refresh-projection".into());
    worker_config.accept_remote_leases = true;
    let worker = Arc::new(Mutex::new(
        DaemonApp::bootstrap(worker_config.clone()).unwrap(),
    ));
    let worker_relay_state = worker.lock().await.relay_client_state();
    let (worker_stop, worker_stop_rx) = watch::channel(false);
    let worker_connector = tokio::spawn(run_daemon_relay_connector(
        Arc::clone(&worker),
        worker_relay_state,
        worker_stop_rx,
    ));
    wait_for_daemon_registration(registry.clone(), &worker_config.daemon_id).await;

    let mut home_config = DaemonConfig::for_tests();
    home_config.relay_url = Some(relay_url);
    home_config.relay_token = Some("binding-refresh-projection".into());
    let home = Arc::new(Mutex::new(
        DaemonApp::bootstrap(home_config.clone()).unwrap(),
    ));
    let room_dir = crate::test_support::TestWorktree::new("binding-refresh-room");
    let (session_id, attachment_id, child_id) = {
        let mut app = home.lock().await;
        let mut rooms = crate::app::KernelSessionService::new(&mut app);
        let (room, _) = rooms.create_session(room_dir.session_request()).unwrap();
        let attachment = rooms
            .attach(AttachRequest::new(
                room.id(),
                "binding-refresh-client",
                ClientCapabilityLevel::InteractiveStructured,
            ))
            .unwrap();
        let child = rooms
            .spawn_agent(
                CreateAgentRequest::new(room.id(), "managed-dev-stub")
                    .with_alias("w1")
                    .with_model("native-tui-idle")
                    .with_kernel(&worker_config.daemon_id),
            )
            .expect("the child is spawned on the worker");
        (
            room.id().to_string(),
            attachment.id().to_string(),
            child.id().to_string(),
        )
    };
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&home), 1);

    // The home renews the child's binding on the same worker (as when the worker comes back).
    let presence = relay_discovery::list_live_kernels_for_machine(
        &home_config,
        &worker_config.host_machine_id,
    )
    .await
    .unwrap()
    .into_iter()
    .find(|kernel| kernel.kernel_id == worker_config.daemon_id)
    .unwrap();
    home.lock()
        .await
        .refresh_remote_agent_binding_to_worker_kernel(&child_id, &presence)
        .expect("the binding is renewed");

    let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        notify: None,
        session_id: session_id.clone(),
        attachment_id,
        target_agent_id: Some(child_id.clone()),
        prompt: "after the renewal\n".to_string(),
        attachments: Vec::new(),
    });
    let command = KernelCommand::from_local_request("after-renewal", None, None, &request);
    let submitted = router.dispatch(command, request).await;

    for app in [&worker, &home] {
        app.lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("clean the fixture's provider processes");
    }
    let _ = worker_stop.send(true);
    let _ = worker_connector.await;
    let _ = relay_stop.send(());
    let _ = relay_task.await;
    assert!(
        matches!(
            submitted,
            Ok(LocalDaemonResponse::PromptSubmitted {
                outcome: crate::session::PromptSubmissionOutcome::Started { .. },
                ..
            })
        ),
        "the prompt reaches the child whose binding was just renewed: {submitted:?}"
    );
}
