use super::*;
use std::sync::atomic::AtomicUsize;

#[test]
fn named_constants_match_row2606_budget() {
    assert_eq!(CLOUD_HTTP_REQUESTS_PER_MINUTE, 100);
    assert_eq!(CLOUD_HTTP_RESERVED_RECONNECT_REQUESTS_PER_MINUTE, 10);
    assert_eq!(CLOUD_HTTP_WINDOW, Duration::from_secs(60));
    assert_eq!(CLOUD_HTTP_MAX_QUEUED_IMMEDIATE, 64);
    assert_eq!(CLOUD_HTTP_MAX_QUEUED_BACKGROUND, 256);
    assert_eq!(CLOUD_HTTP_MAX_429_RETRIES, 2);
}

#[test]
fn cloud_address_key_normalizes_scheme_host_port() {
    assert_eq!(
        cloud_address_key("https://Cloud.Chariox.ai:443/kernels/presence?foo=1"),
        "https://cloud.chariox.ai"
    );
    assert_eq!(
        cloud_address_key("https://cloud.chariox.ai/kernels/presence"),
        cloud_address_key("https://cloud.chariox.ai/control-plane")
    );
    assert_eq!(
        cloud_address_key("http://127.0.0.1:4100/a"),
        "http://127.0.0.1:4100"
    );
    assert_ne!(
        cloud_address_key("http://127.0.0.1:4100/a"),
        cloud_address_key("http://127.0.0.1:4101/a")
    );
}

#[test]
fn priority_strictly_reserves_immediate_for_person_actions_only() {
    for path in [
        "/auth/device/start",
        "/auth/logout",
        "/pairing-tokens",
        "/clients/pair",
        "/kernels/gateway-client",
        "/kernels/unlink",
        "/kernels/account/list",
        "/kernels/account/unlink",
        "/kernels/account/undo-unlink",
        "/kernels/rebind-machine",
        "/v1/kernels/bootstrap/exchange",
        "/v1/kernels/bootstrap/confirm",
        "/v1/kernels/runtime-identity",
        "/v1/kernel-enrollment-tickets",
        "/v1/kernel-enrollment/waiting?userCode=ABCD-EFGH",
        "/v1/phone-sign-ins",
        "/v1/phone-sign-ins/code?userCode=ABCD-EFGH",
        "/v1/phone-sign-ins/end",
        "/v1/phone-sign-ins/notices/clear",
        "/v1/phone-sign-ins/permission",
    ] {
        assert_eq!(
            priority_for_cloud_path(path),
            CloudHttpPriority::Immediate,
            "expected person action {path} to be Immediate"
        );
    }

    for path in [
        "/kernels/presence",
        "/auth/device/poll",
        "/auth/kernel/migrate",
        "/relay/token",
        "/control-plane",
        "/relay/targets?accountId=a&realmId=r",
        "/v1/phone-sign-ins/notices",
        "/v1/kernels/activity",
        "/v1/kernels/quiescence/poll",
        "/v1/kernels/context/ticket",
        "/v1/catalog.json",
    ] {
        assert_eq!(
            priority_for_cloud_path(path),
            CloudHttpPriority::Background,
            "expected automatic/background route {path} to be Background"
        );
    }
}

#[test]
fn periodic_coalesce_keys_only_cover_periodic_poll_and_heartbeat_routes() {
    for periodic in [
        "/kernels/presence",
        "/v1/phone-sign-ins/notices",
        "/v1/kernels/activity",
        "/v1/kernels/quiescence/poll",
    ] {
        assert_eq!(coalesce_key_for_cloud_path(periodic), Some(periodic));
    }
    for non_periodic in [
        "/control-plane",
        "/relay/targets",
        "/relay/token",
        "/kernels/unlink",
        "/auth/device/start",
        "/auth/device/poll",
    ] {
        assert_eq!(coalesce_key_for_cloud_path(non_periodic), None);
    }
}

#[test]
fn parse_retry_after_handles_seconds_http_date_and_bounds() {
    assert_eq!(parse_retry_after_header(None), DEFAULT_429_PAUSE);
    assert_eq!(parse_retry_after_header(Some("")), DEFAULT_429_PAUSE);
    assert_eq!(parse_retry_after_header(Some("3")), Duration::from_secs(3));
    assert_eq!(
        parse_retry_after_header(Some("9999")),
        MAX_RETRY_AFTER_PAUSE
    );
    let future = (Utc::now() + chrono::Duration::seconds(12)).to_rfc2822();
    let parsed = parse_retry_after_header(Some(&future));
    assert!(
        parsed >= Duration::from_secs(9) && parsed <= Duration::from_secs(13),
        "unexpected RFC 2822 Retry-After parse: {parsed:?}"
    );
}

#[tokio::test]
async fn reserved_immediate_slice_stays_free_under_background_flood() {
    let gate = Arc::new(CloudHttpGate::with_limits(
        10,
        2,
        Duration::from_millis(350),
    ));
    let cloud = "https://cloud.example.test";

    for i in 0..8 {
        let _slot = gate
            .acquire(
                &format!("{cloud}/v1/kernels/activity?i={i}"),
                CloudHttpPriority::Background,
            )
            .await
            .unwrap();
    }

    let bg_completed = Arc::new(AtomicUsize::new(0));
    let mut bg_tasks = Vec::new();
    for i in 0..4 {
        let gate = Arc::clone(&gate);
        let done = Arc::clone(&bg_completed);
        let url = format!("{cloud}/control-plane?bg={i}");
        bg_tasks.push(tokio::spawn(async move {
            let _slot = gate
                .acquire(&url, CloudHttpPriority::Background)
                .await
                .unwrap();
            done.fetch_add(1, Ordering::SeqCst);
        }));
    }

    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        bg_completed.load(Ordering::SeqCst),
        0,
        "background requests beyond 8 must wait for the window"
    );

    let imm_start = Instant::now();
    let _s1 = gate
        .acquire(
            &format!("{cloud}/kernels/unlink"),
            CloudHttpPriority::Immediate,
        )
        .await
        .unwrap();
    let _s2 = gate
        .acquire(
            &format!("{cloud}/auth/device/start"),
            CloudHttpPriority::Immediate,
        )
        .await
        .unwrap();
    assert!(
        imm_start.elapsed() < Duration::from_millis(120),
        "reserved person-action calls must not wait behind queued background work"
    );

    for task in bg_tasks {
        task.await.unwrap();
    }
    assert_eq!(
        bg_completed.load(Ordering::SeqCst),
        4,
        "excess background requests must complete after window rolls over, never dropped"
    );
}

#[tokio::test]
async fn shared_429_pause_blocks_all_callers_for_same_address_only() {
    let gate = Arc::new(CloudHttpGate::with_limits(100, 10, Duration::from_secs(60)));
    let cloud_a = "https://cloud-a.example.test";
    let cloud_b = "https://cloud-b.example.test";

    gate.record_pause_duration(cloud_a, Duration::from_millis(220));

    let b_start = Instant::now();
    let _sb = gate
        .acquire(
            &format!("{cloud_b}/control-plane"),
            CloudHttpPriority::Background,
        )
        .await
        .unwrap();
    assert!(
        b_start.elapsed() < Duration::from_millis(80),
        "429 pause on Cloud A must not pause Cloud B"
    );

    let a_start = Instant::now();
    let g1 = Arc::clone(&gate);
    let g2 = Arc::clone(&gate);
    let (r1, r2) = tokio::join!(
        async move {
            let _slot = g1
                .acquire(
                    &format!("{cloud_a}/kernels/unlink"),
                    CloudHttpPriority::Immediate,
                )
                .await
                .unwrap();
            a_start.elapsed()
        },
        async move {
            let _slot = g2
                .acquire(
                    &format!("{cloud_a}/control-plane"),
                    CloudHttpPriority::Background,
                )
                .await
                .unwrap();
            a_start.elapsed()
        }
    );
    assert!(
        r1 >= Duration::from_millis(180),
        "immediate waiter exited early: {r1:?}"
    );
    assert!(
        r2 >= Duration::from_millis(180),
        "background waiter exited early: {r2:?}"
    );
}

#[tokio::test]
async fn bounded_queue_rejects_overflow_and_coalesces_periodic_waiters() {
    let gate = Arc::new(CloudHttpGate::with_limits_and_queue_bounds(
        4,
        1,
        Duration::from_millis(300),
        2,
        3,
    ));
    let cloud = "https://bounded.example.test";

    // Fill the 3 background slots.
    for _ in 0..3 {
        let _slot = gate
            .acquire(cloud, CloudHttpPriority::Background)
            .await
            .unwrap();
    }

    // Spawn 5 periodic /kernels/presence waiters: all share the same coalesce_key,
    // so only ONE stays queued and the earlier 4 receive Superseded immediately.
    let mut periodic_handles = Vec::new();
    for _ in 0..5 {
        let g = Arc::clone(&gate);
        periodic_handles.push(tokio::spawn(async move {
            g.acquire_with_options(
                cloud,
                CloudHttpPriority::Background,
                Some("/kernels/presence"),
                None,
            )
            .await
            .map(|_| ())
        }));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // Meanwhile, non-periodic background waiters fill the remaining 2 queue slots (total 3)
    // on two distinct routes, so a brand-new third route hits QueueFull, while a newer call
    // on an existing regular route evicts the OLDEST queued call of that same kind.
    let g_a1 = Arc::clone(&gate);
    let url_a = format!("{cloud}/relay/targets");
    let url_a1 = url_a.clone();
    let oldest_a = tokio::spawn(async move {
        g_a1.acquire_with_options(&url_a1, CloudHttpPriority::Background, None, None)
            .await
            .map(|_| ())
    });
    let g_b = Arc::clone(&gate);
    let url_b = format!("{cloud}/control-plane");
    let waiter_b = tokio::spawn(async move {
        g_b.acquire_with_options(&url_b, CloudHttpPriority::Background, None, None)
            .await
            .map(|_| ())
    });
    tokio::time::sleep(Duration::from_millis(20)).await;

    let overflow = gate
        .acquire_with_options(
            &format!("{cloud}/other-background"),
            CloudHttpPriority::Background,
            None,
            None,
        )
        .await;
    assert_eq!(
        overflow.err(),
        Some(CloudHttpAcquireError::QueueFull),
        "queue beyond bounded capacity with no same-kind regular call must reject with QueueFull"
    );

    let g_a2 = Arc::clone(&gate);
    let url_a2 = url_a.clone();
    let newer_a = tokio::spawn(async move {
        g_a2.acquire_with_options(&url_a2, CloudHttpPriority::Background, None, None)
            .await
            .map(|_| ())
    });
    assert_eq!(
        oldest_a.await.unwrap(),
        Err(CloudHttpAcquireError::Superseded),
        "when background queue is full, oldest regular call of the same kind must give way"
    );

    let mut superseded_count = 0usize;
    let mut periodic_ok_count = 0usize;
    for handle in periodic_handles {
        match handle.await.unwrap() {
            Ok(()) => periodic_ok_count += 1,
            Err(CloudHttpAcquireError::Superseded) => superseded_count += 1,
            Err(other) => panic!("unexpected periodic error: {other:?}"),
        }
    }
    assert_eq!(
        superseded_count, 4,
        "4 older periodic waiters must be superseded"
    );
    assert_eq!(
        periodic_ok_count, 1,
        "exactly 1 latest periodic waiter must proceed"
    );

    waiter_b
        .await
        .unwrap()
        .expect("queued /control-plane waiter must complete");
    newer_a
        .await
        .unwrap()
        .expect("newer /relay/targets waiter must complete");

    let snap = gate.snapshot();
    assert_eq!(snap.queue_full_rejections, 1);
    assert_eq!(snap.coalesced_supersedes, 5);
}

#[tokio::test]
async fn cancel_unused_releases_slot_without_burning_window() {
    let gate = CloudHttpGate::with_limits(2, 1, Duration::from_secs(60));
    let cloud = "https://unused-slot.example.test";

    // Acquire and cancel_unused 5 times in a row on a 1-background-slot bucket:
    // none of them may burn the 60s window!
    for _ in 0..5 {
        let slot = gate
            .acquire(cloud, CloudHttpPriority::Background)
            .await
            .unwrap();
        slot.cancel_unused();
    }
    assert_eq!(gate.snapshot().unused_releases, 5);

    // The 1 background slot must STILL be immediately available right now!
    let started = Instant::now();
    let _slot = gate
        .acquire(cloud, CloudHttpPriority::Background)
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "cancel_unused must not burn a 60s completed slot"
    );
}

#[tokio::test]
async fn persisted_gate_survives_restart_and_shares_budget_and_429_across_two_kernels() {
    let temp = crate::test_support::TestTempDir::new("row2606-persisted-gate");
    let state_path = temp.path().join("cloud-http-gate").join("state.json");
    let cloud = "https://shared-owner.example.test";

    // 1. Two independent kernel gates sharing one state file share a single 10/window
    //    budget (8 background + 2 reserved immediate) — never 20 combined!
    let kernel_a = Arc::new(CloudHttpGate::with_limits_and_state_path(
        10,
        2,
        Duration::from_millis(500),
        state_path.clone(),
    ));
    let kernel_b = Arc::new(CloudHttpGate::with_limits_and_state_path(
        10,
        2,
        Duration::from_millis(500),
        state_path.clone(),
    ));

    // Kernel A uses 5 background slots, Kernel B uses 3 -> 8/8 shared background used.
    let mut first_completed_at: Option<Instant> = None;
    for _ in 0..5 {
        let _s = kernel_a
            .acquire(cloud, CloudHttpPriority::Background)
            .await
            .unwrap();
        drop(_s);
        first_completed_at.get_or_insert_with(Instant::now);
    }
    for _ in 0..3 {
        let _s = kernel_b
            .acquire(cloud, CloudHttpPriority::Background)
            .await
            .unwrap();
    }
    let first_completed_at = first_completed_at.unwrap();

    // Kernel B's 4th background request (9th combined) must WAIT until window rolls over!
    let kb_wait = {
        let kb = Arc::clone(&kernel_b);
        tokio::spawn(async move {
            let _s = kb
                .acquire(cloud, CloudHttpPriority::Background)
                .await
                .unwrap();
            Instant::now()
        })
    };
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !kb_wait.is_finished(),
        "two sibling kernels must share one background limit (8), not double it (16)"
    );

    // Meanwhile, Kernel A's Immediate person action uses one of the 2 shared reserved slots immediately!
    let imm_started = Instant::now();
    let _imm = kernel_a
        .acquire(cloud, CloudHttpPriority::Immediate)
        .await
        .unwrap();
    assert!(
        imm_started.elapsed() < Duration::from_millis(300),
        "shared reserved immediate slot must remain immediately usable"
    );

    let admitted_at = kb_wait.await.unwrap();
    let since_first = admitted_at.saturating_duration_since(first_completed_at);
    assert!(
        since_first >= Duration::from_millis(450),
        "9th combined background call exited early after {since_first:?} from 1st completion"
    );

    // 2. Shared 429 pause across two kernels + restart persistence:
    //    Kernel A records a 429 pause, then BOTH Kernel A and Kernel B drop (restart).
    //    A freshly booted Kernel C must STILL honor the active 429 pause!
    let pause_cloud = "https://restart-pause.example.test";
    kernel_a.record_pause_duration(pause_cloud, Duration::from_millis(350));
    drop(kernel_a);
    drop(kernel_b);

    let kernel_c =
        CloudHttpGate::with_limits_and_state_path(10, 2, Duration::from_secs(60), state_path);
    let restart_start = Instant::now();
    let _slot_after_restart = kernel_c
        .acquire(pause_cloud, CloudHttpPriority::Immediate)
        .await
        .unwrap();
    let restart_wait = restart_start.elapsed();
    assert!(
        restart_wait >= Duration::from_millis(250),
        "restarted kernel must honor persisted 429 pause, waited only {restart_wait:?}"
    );
}

#[tokio::test]
async fn many_rooms_and_runaway_caller_stay_within_limit_without_losing_requests() {
    let window = Duration::from_millis(350);
    let gate = Arc::new(CloudHttpGate::with_limits(10, 2, window));
    let cloud = "https://rooms.example.test";
    let timestamps = Arc::new(Mutex::new(Vec::<Instant>::new()));

    // 25 Rooms each fire 1 background request (25 total) alongside 1 runaway caller
    // firing 5 background requests + 2 cancelled waiters.
    let mut handles = Vec::new();
    for room in 0..25 {
        let gate = Arc::clone(&gate);
        let ts = Arc::clone(&timestamps);
        let url = format!("{cloud}/control-plane?room={room}");
        handles.push(tokio::spawn(async move {
            let _slot = gate
                .acquire(&url, CloudHttpPriority::Background)
                .await
                .unwrap();
            ts.lock().unwrap().push(Instant::now());
        }));
    }
    for seq in 0..5 {
        let gate = Arc::clone(&gate);
        let ts = Arc::clone(&timestamps);
        let url = format!("{cloud}/relay/targets?seq={seq}");
        handles.push(tokio::spawn(async move {
            let _slot = gate
                .acquire(&url, CloudHttpPriority::Background)
                .await
                .unwrap();
            ts.lock().unwrap().push(Instant::now());
        }));
    }
    let cancelled: Vec<_> = (0..2)
        .map(|i| {
            let gate = Arc::clone(&gate);
            let url = format!("{cloud}/control-plane?cancel={i}");
            tokio::spawn(async move {
                let _ = gate.acquire(&url, CloudHttpPriority::Background).await;
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(20)).await;
    for handle in cancelled {
        handle.abort();
    }

    for handle in handles {
        handle.await.unwrap();
    }
    let mut all = timestamps.lock().unwrap().clone();
    all.sort();
    assert_eq!(all.len(), 30, "all 30 non-cancelled requests must complete");

    let check_window = Duration::from_millis(310);
    for (i, &start) in all.iter().enumerate() {
        let in_window = all[i..]
            .iter()
            .take_while(|t| t.saturating_duration_since(start) < check_window)
            .count();
        assert!(
            in_window <= 8,
            "background rate exceeded 8 per window ({in_window} in {check_window:?})"
        );
    }
}

#[tokio::test]
async fn row2606_overlapping_device_polls_do_not_abort_signin_or_supersede_other_device_code() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let api_url = format!("http://{addr}");
    let server_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server_stop_bg = Arc::clone(&server_stop);

    let server = std::thread::spawn(move || {
        let mut served = 0usize;
        while served < 2 && !server_stop_bg.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let body = r#"{"status":"authorization_pending","intervalSeconds":5}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    served += 1;
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    // Hold the bucket paused briefly so overlapping device polls queue in the gate.
    shared_cloud_http_gate().record_pause_duration(&api_url, Duration::from_millis(300));

    let url_a1 = api_url.clone();
    let poll_a1 = tokio::spawn(async move {
        crate::runtime::cloud_api_client::post_cloud_device_poll(url_a1, "code-a".into(), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;

    let url_b = api_url.clone();
    let poll_b = tokio::spawn(async move {
        crate::runtime::cloud_api_client::post_cloud_device_poll(url_b, "code-b".into(), false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;

    let url_a2 = api_url.clone();
    let poll_a2 = tokio::spawn(async move {
        crate::runtime::cloud_api_client::post_cloud_device_poll(url_a2, "code-a".into(), false)
            .await
    });

    let (res_a1, res_b, res_a2) = tokio::join!(poll_a1, poll_b, poll_a2);
    server_stop.store(true, Ordering::Release);
    server.join().unwrap();
    let err_a1 = res_a1
        .unwrap()
        .expect_err("earlier overlapping poll for code-a must be superseded");
    match &err_a1 {
        DaemonError::LocalTransport { operation, message } => {
            assert_eq!(
                *operation, "cloud relay request",
                "superseded device poll must keep transient poll operation so sign-in returns AuthorizationPending, got: {err_a1:?}"
            );
            assert!(
                !message.starts_with("cloud relay request failed with "),
                "superseded device poll must pass poll_failure_may_pass, got: {message}"
            );
        }
        other => panic!("expected transient LocalTransport error, got: {other:?}"),
    }
    assert_eq!(
        res_b
            .unwrap()
            .expect("poll for distinct device_code code-b must NOT be superseded by code-a")
            .status,
        "authorization_pending"
    );
    assert_eq!(
        res_a2
            .unwrap()
            .expect("latest poll for code-a must succeed after pause")
            .status,
        "authorization_pending"
    );
}

#[test]
fn row2606_slow_body_read_and_persisted_flock_do_not_block_tokio_worker() {
    use fs2::FileExt;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();

    // Part A: slow streaming HTTP body must be read off the Tokio async worker.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().unwrap();
    let api_url = format!("http://{addr}");
    let body_server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let body = r#"{"ok":true,"v":1234}"#;
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(headers.as_bytes()).unwrap();
        stream.flush().unwrap();
        std::thread::sleep(Duration::from_millis(350));
        let _ = stream.write_all(body.as_bytes());
    });

    rt.block_on(async {
        let ticks = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ticks_bg = Arc::clone(&ticks);
        let stop_bg = Arc::clone(&stop);
        let ticker = tokio::spawn(async move {
            while !stop_bg.load(Ordering::Acquire) {
                ticks_bg.fetch_add(1, Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let value: serde_json::Value =
            crate::runtime::cloud_api_client::post_cloud_json(api_url, "/control-plane", serde_json::json!({}))
                .await
                .expect("slow body response must decode");
        stop.store(true, Ordering::Release);
        ticker.await.unwrap();
        assert_eq!(value["v"], 1234);
        let observed = ticks.load(Ordering::Relaxed);
        assert!(
            observed >= 5,
            "slow ureq body read blocked the sole Tokio worker (only {observed} ticks during 350ms body stream)"
        );
    });
    body_server.join().unwrap();

    // Part B: holding the persisted gate flock must not block the sole Tokio worker.
    let dir = crate::test_support::TestTempDir::new("row2606-flock-nonblock");
    let state_path = dir.path().join("gate.json");
    let lock_path = dir.path().join("gate.json.lock");
    let lock_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    lock_file.lock_exclusive().unwrap();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        let _ = lock_file.unlock();
        drop(lock_file);
    });

    rt.block_on(async {
        let gate =
            CloudHttpGate::with_limits_and_state_path(10, 2, Duration::from_secs(60), state_path);
        let ticks = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ticks_bg = Arc::clone(&ticks);
        let stop_bg = Arc::clone(&stop);
        let ticker = tokio::spawn(async move {
            while !stop_bg.load(Ordering::Acquire) {
                ticks_bg.fetch_add(1, Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let _slot = gate
            .acquire("https://cloud-flock.example/control-plane", CloudHttpPriority::Immediate)
            .await
            .expect("acquire must succeed once flock releases");
        stop.store(true, Ordering::Release);
        ticker.await.unwrap();
        let observed = ticks.load(Ordering::Relaxed);
        assert!(
            observed >= 5,
            "persisted gate flock blocked the sole Tokio worker (only {observed} ticks during 300ms lock)"
        );
    });
    releaser.join().unwrap();
}

#[tokio::test]
async fn row2606_post_cloud_json_with_timeout_honors_caller_timeout_while_queued() {
    // Unique loopback address that never even dials because the gate is paused for 30s.
    let api_url = "http://127.0.0.1:19999".to_string();
    shared_cloud_http_gate().record_pause_duration(&api_url, Duration::from_secs(30));

    let started = Instant::now();
    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        crate::runtime::cloud_api_client::post_cloud_json_with_timeout::<serde_json::Value>(
            api_url,
            "/control-plane",
            serde_json::json!({"action": "released_kernel"}),
            Duration::from_millis(250),
        ),
    )
    .await;
    let elapsed = started.elapsed();
    let inner =
        outcome.expect("post_cloud_json_with_timeout hung in the gate past its 250ms timeout");
    assert!(
        inner.is_err(),
        "paused probe past its 250ms timeout must return Err"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "probe must return near its 250ms timeout, took {elapsed:?}"
    );
}

#[test]
fn row2606_delayed_device_poll_body_does_not_block_tokio_worker() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().unwrap();
    let api_url = format!("http://{addr}");
    let body_server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let body = r#"{"status":"authorization_pending","intervalSeconds":5}"#;
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(headers.as_bytes()).unwrap();
        stream.flush().unwrap();
        std::thread::sleep(Duration::from_millis(350));
        let _ = stream.write_all(body.as_bytes());
    });

    rt.block_on(async {
        let ticks = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ticks_bg = Arc::clone(&ticks);
        let stop_bg = Arc::clone(&stop);
        let ticker = tokio::spawn(async move {
            while !stop_bg.load(Ordering::Acquire) {
                ticks_bg.fetch_add(1, Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let resp = crate::runtime::cloud_api_client::post_cloud_device_poll(
            api_url,
            "code-slow-body".into(),
            false,
        )
        .await
        .expect("delayed device poll body must decode");
        stop.store(true, Ordering::Release);
        ticker.await.unwrap();
        assert_eq!(resp.status, "authorization_pending");
        let observed = ticks.load(Ordering::Relaxed);
        assert!(
            observed >= 5,
            "delayed device-poll body read blocked the sole Tokio worker (only {observed} ticks during 350ms body stream)"
        );
    });
    body_server.join().unwrap();
}

#[tokio::test]
async fn row2606_cancelled_persisted_admission_immediately_releases_slot_for_next_waiter() {
    use fs2::FileExt;

    let dir = crate::test_support::TestTempDir::new("row2606-cancel-persisted-lease");
    let state_path = dir.path().join("gate.json");
    let lock_path = dir.path().join("gate.json.lock");
    let lock_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    lock_file.lock_exclusive().unwrap();

    // 1-slot persisted gate with a 60s window: if the cancelled caller leaks its
    // persisted in-flight lease, the second waiter would stall for 60 seconds.
    let gate = Arc::new(CloudHttpGate::with_limits_and_state_path(
        1,
        0,
        Duration::from_secs(60),
        state_path,
    ));
    let url = "https://cloud-cancel-lease.example/control-plane";

    let gate_c = Arc::clone(&gate);
    let cancelled = tokio::spawn(async move {
        let _ = gate_c.acquire(url, CloudHttpPriority::Immediate).await;
    });
    // Let the acquiring future enter spawn_blocking and block on the flock.
    tokio::time::sleep(Duration::from_millis(80)).await;
    cancelled.abort();
    let _ = cancelled.await;

    // Now release the flock so the orphaned spawn_blocking task finishes, creates its
    // PendingPersistedLease, and immediately drops it (releasing the persisted lease).
    let _ = lock_file.unlock();
    drop(lock_file);

    let next_slot = tokio::time::timeout(
        Duration::from_secs(2),
        gate.acquire(url, CloudHttpPriority::Immediate),
    )
    .await
    .expect("cancelled persisted admission leaked the 1-slot lease")
    .expect("next waiter must acquire the released slot immediately");
    drop(next_slot);
}
