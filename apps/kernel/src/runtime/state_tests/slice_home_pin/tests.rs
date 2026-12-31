// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The slice pulls what it copies from its home. It has no Cloud profile to discover the home
// with, so the home it is provisioned to is the one kernel it can name as a source.
#[tokio::test]
async fn a_slice_names_its_pinned_home_as_a_transfer_source_without_cloud_discovery() {
    let mut worker = crate::config::DaemonConfig::for_tests();
    let mut home = crate::config::DaemonConfig::for_tests();
    home.daemon_id = "home-kernel".into();
    worker.cloud_relay = None;
    worker.managed_slice_relay_owner_public_key = Some(home.relay_public_key.clone());
    worker.room_environment_worker_binding = Some(crate::config::RoomEnvironmentWorkerBinding {
        home_kernel_id: home.daemon_id.clone(),
        home_public_key: home.relay_public_key.clone(),
        session_id: "home-session".into(),
        slice_id: "owned-slice".into(),
        provisioned_slice_id: Some("owned-slice".into()),
    });
    let app = crate::DaemonApp::bootstrap(worker).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let runtime = router.runtime_state();
    // The transfer's source resolves to the pinned home and links to it...
    assert_eq!(
        runtime
            .resolve_peer_kernel(&home.daemon_id)
            .await
            .expect("the pinned home is a source the slice can reach"),
        Some(home.daemon_id.clone())
    );
    runtime
        .peer_files(&home.daemon_id, &home.daemon_id)
        .expect("the slice pulls from its pinned home");
    // ...and any other kernel still needs the Cloud discovery a slice does not have.
    assert!(runtime
        .resolve_peer_kernel("some-other-kernel")
        .await
        .is_err());
}

/// Cloud, whose kernel list has none of the kernels asked for, how often it was asked and whether
/// it still answers.
async fn cloud_without_the_kernels() -> (
    String,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let lists = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = lists.clone();
    let answers = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let answering = answers.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                request.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |length| length.trim().parse().unwrap());
                if n == 0 || body.len() >= length {
                    break;
                }
            }
            if !answering.load(std::sync::atomic::Ordering::SeqCst) {
                // The caller's time limit.
                tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
                continue;
            }
            let body = if request.starts_with(b"GET /relay/targets?") {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                r#"{"targets":[{"daemonId":"one","machineId":"machine-one","status":"ONLINE"}]}"#
            } else {
                r#"{"token":"secret","expiresAt":"2099-01-01T00:00:00Z"}"#
            };
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    (url, lists, answers)
}

/// A home with a relay, this Cloud, and a slice whose worker is the kernel `worker`.
async fn home_with_a_slice(api_url: String, worker: &str) -> crate::DaemonApp {
    let relay = chariox_relay::RelayServer::new(chariox_relay::RelayConfig {
        host: "127.0.0.1".into(),
        port: 0,
        shared_token: Some("secret".into()),
    });
    let listener = relay.bind_listener().await.unwrap();
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        relay
            .run_listener_until(listener, std::future::pending::<()>())
            .await
            .unwrap();
    });
    let mut config = crate::config::DaemonConfig::for_tests();
    config.relay_url = Some(relay_url.clone());
    config.relay_token = Some("secret".into());
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        api_url,
        relay_url,
        account_id: "account".into(),
        user_id: "user".into(),
        realm_id: "realm".into(),
        machine_id: Some("machine".into()),
        kernel_credential: Some("synthetic-enrollment".into()),
        kernel_public_key_thumbprint: Some("synthetic-pin".into()),
        ..Default::default()
    });
    let app = crate::DaemonApp::bootstrap(config.clone()).unwrap();
    let mut slice = app
        .slices()
        .create(
            &config.daemon_id,
            &config.host_machine_id,
            crate::slice::CreateSliceInput {
                source_slice_ref: None,
                name: "desktop".into(),
                backend: crate::slice::SliceBackendKind::LocalDocker,
                os: "linux".into(),
                display_mode: crate::slice::SliceDisplayMode::Headed,
                display_backend: Default::default(),
                workspace_id: None,
                worktree_id: None,
                workspace_mount: None,
                development: None,
                worker_kernel_ref: None,
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                now_ms: 1,
            },
        )
        .unwrap();
    slice.worker_kernel_ref = worker.into();
    app.slices().restore_records(vec![slice]);
    app
}

// The Room waits while the sign-in of a new Claude agent is checked. Cloud never lists the worker
// of a slice, so waiting for its next kernel list cannot help. A machine that just returned is on it.
#[tokio::test]
async fn a_claude_agent_for_a_slice_does_not_wait_for_clouds_next_list() {
    use std::time::Duration;
    let (api_url, lists, _) = cloud_without_the_kernels().await;
    // A slice on a computer reached over SSH has a plain kernel id for its worker.
    let worker = "kernel-of-the-slice";
    let app = home_with_a_slice(api_url, worker).await;
    let profile = app.config().cloud_relay.clone().unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let runtime = router.runtime_state();
    // The five extra questions of the minute are used up for both names.
    use crate::transport::relay_discovery::authorization::lists_online;
    while lists.load(std::sync::atomic::Ordering::SeqCst) < 11 {
        for name in [worker, "machine-that-is-off"] {
            assert!(!lists_online(&profile, name).await.unwrap());
            tokio::time::sleep(Duration::from_millis(70)).await;
        }
    }
    let mut took = Vec::new();
    for name in [worker, "machine-that-is-off"] {
        let started = std::time::Instant::now();
        let request = crate::agent::CreateAgentRequest::new("room", "claude").with_kernel(name);
        // Nothing is found: refusing is the placement's part.
        runtime
            .prepare_claude_login_for_worker(&request, name)
            .await
            .unwrap();
        took.push(started.elapsed());
    }
    println!(
        "CLAUDE slice {:?}, machine that is off {:?}",
        took[0], took[1]
    );
    // The pauses of one look take 750 ms.
    assert!(took[0] < Duration::from_secs(2), "slice: {:?}", took[0]);
    assert!(took[1] > Duration::from_secs(2), "machine: {:?}", took[1]);
}

// Each step of a start looked for the machine again, and each look waited out a Cloud that does
// not answer. The first one ends the start now, unless Cloud is not needed to find the kernel.
#[tokio::test]
async fn a_start_on_a_machine_that_is_off_ends_with_the_first_silent_question() {
    use crate::app::DaemonAppUpperExt as _;
    let (api_url, _, answers) = cloud_without_the_kernels().await;
    let worker = "kernel-of-the-slice";
    let app = home_with_a_slice(api_url, worker).await;
    let paired = "kernel-paired-directly";
    app.relay_client_state().read().await.test_pair_directly(
        serde_json::from_value(serde_json::json!({
            "kernel_id": paired, "machine_id": "machine-paired", "public_key": "synthetic-key",
        }))
        .unwrap(),
    );
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let runtime = router.runtime_state();
    let off = || Some("machine-that-is-off".to_string());
    // Cloud answers: the placement goes on looking, the machine may be coming back.
    assert_eq!(runtime.settle_kernel_ref(off()).await.unwrap(), off());
    answers.store(false, std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(5_100)).await;
    let started = std::time::Instant::now();
    let refused = runtime.settle_kernel_ref(off()).await.unwrap_err();
    let took = started.elapsed();
    println!("START while Cloud is silent: {refused} after {took:?}");
    assert!(
        refused.to_string().contains("kernel_unreachable"),
        "{refused}"
    );
    assert!(took < std::time::Duration::from_secs(4), "{took:?}");
    for found_without_cloud in [worker, paired] {
        let named = Some(found_without_cloud.to_string());
        assert_eq!(
            runtime.settle_kernel_ref(named.clone()).await.unwrap(),
            named
        );
    }
}
