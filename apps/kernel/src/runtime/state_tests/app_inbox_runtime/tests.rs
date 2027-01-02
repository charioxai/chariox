// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Regression for accepted work held through a native crash-loop quarantine.
use super::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
#[allow(unused_imports)]
use crate::runtime::state::DaemonAppStateExt as _;
use crate::{
    durable_state::{
        app_state::{fixture_inbox_installation, AppStateOperation},
        app_wakes::{AppWakeOperation, AppWakeOutcome},
    },
    runtime::{app_operation_budget::AppOperationBudget, router::CommandRouter},
    DaemonApp, DaemonConfig,
};
use chariox_app_package::{verify, VerificationPolicy};
use chariox_app_runtime::{
    app_inbox::MAX_ATTEMPTS,
    managed_state::{Wake, WakeChange},
    release_store::{ReleaseStore, StageBudget},
};
use serde_json::json;
use std::{sync::Arc, time::Duration};

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        fn writable(path: &std::path::Path) {
            use std::os::unix::fs::PermissionsExt;
            if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
                if let Ok(children) = std::fs::read_dir(path) {
                    for child in children.flatten() {
                        writable(&child.path());
                    }
                }
            }
        }
        // Only this disposable test kernel's sealed release roots.
        writable(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn wait(mut ready: impl FnMut() -> bool) {
    let end = tokio::time::Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(
            tokio::time::Instant::now() < end,
            "native lifecycle timed out"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn counts(state: &KernelRuntimeState) -> InboxCounts {
    let AppInboxOutcome::Routes(routes) = state
        .owned
        .durable_state_store
        .app_inbox(AppInboxOperation::Routes {
            owner: "alice".into(),
            installation: "installed".into(),
        })
        .unwrap()
    else {
        panic!("inbox routes")
    };
    routes.into_iter().next().unwrap().1
}

/// The accepted items a delivery pass at `now_ms` would take.
fn held_inbox(
    store: &crate::durable_state::DurableKernelStateStore,
    now_ms: u64,
) -> Vec<InboxItem> {
    let AppInboxOutcome::Due(due) = store
        .app_inbox(AppInboxOperation::Due { now_ms, limit: 8 })
        .unwrap()
    else {
        panic!("held inbox")
    };
    due
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quarantined_inbox_and_wake_keep_attempts_and_deliver_once_after_explicit_start() {
    let config = DaemonConfig::for_tests();
    let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    let control = app.app_control_service();
    let observations = control.lifecycle().fixture_inbox_workers();
    let (bytes, publisher) = fixture_inbox_installation(&store, "alice");
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &package,
            &bytes,
            StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
    let state = router.runtime_state();
    store
        .app_inbox(AppInboxOperation::CreateRoute {
            route: InboxRoute {
                route_id: "crash".into(),
                owner_id: "alice".into(),
                installation_id: "installed".into(),
                event_name: "received".into(),
                source_event_type: "fixture.crash".into(),
                source_event_version: 1,
                active: true,
                paused: false,
                app_managed: false,
                source: None,
            },
            now_ms: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    control
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    // Four acknowledged native crashes; restarts retain the real 1/4/16 s backoff.
    for crash in 1..=4 {
        wait(|| control.active_app_lease("alice", "installed").is_some()).await;
        state
            .accept_app_inbox_occurrence(
                "alice",
                "installed",
                "crash",
                &format!("crash-{crash}"),
                json!({"text":"crash"}),
            )
            .await
            .unwrap();
        wait(|| counts(&state).delivered == crash).await;
        wait(|| {
            store
                .app_worker_status("alice", "installed")
                .unwrap()
                .is_some_and(|s| {
                    s.failures == crash as u32
                        && s.phase
                            == crate::durable_state::app_worker_lifecycle::WorkerPhase::Failed
                })
        })
        .await;
        if crash < 4 {
            wait(|| {
                let _ = control.lifecycle().start_on_demand_blocking(
                    "alice",
                    "installed",
                    tokio::runtime::Handle::current(),
                );
                control.active_app_lease("alice", "installed").is_some()
            })
            .await;
        }
    }
    assert!(store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap()
        .is_quarantined());
    // Both maintenance and a due planner remove the stale idle-start catalog.
    control.lifecycle().fixture_dormant_catalog();
    assert!(control.is_app_dormant("alice", "installed"));
    state.prune_dormant_apps().await;
    assert!(!control.is_app_dormant("alice", "installed"));
    control.lifecycle().fixture_dormant_catalog();
    let catalog = store
        .active_app_event_catalog("alice", "installed")
        .unwrap();
    store
        .execute_app_state(
            "alice",
            catalog,
            AppStateOperation::Schedule {
                wakes: vec![WakeChange::Set(Wake {
                    id: "held-wake".into(),
                    due_at_ms: crate::session::unix_epoch_ms(),
                    revision: "r1".into(),
                })],
                wakes_count_as_use: false,
            },
            AppOperationBudget::from_supervisor(|| false),
        )
        .unwrap();
    assert!(!state
        .accept_app_inbox_occurrence(
            "alice",
            "installed",
            "crash",
            "control",
            json!({"text":"kept"})
        )
        .await
        .unwrap());
    // Advance the production delivery pass beyond every retry deadline and the
    // former eight-attempt budget, without waiting minutes in the test suite.
    let mut at = crate::session::unix_epoch_ms();
    for _ in 1..=MAX_ATTEMPTS + 2 {
        at += 60_000;
        let held = held_inbox(&store, at);
        assert_eq!(held.len(), 1, "every pass finds the held item due");
        assert_eq!(
            held[0].attempts, 0,
            "quarantine must not consume delivery attempts"
        );
        let pass_started = std::time::Instant::now();
        state.app_inbox_pass(at).await;
        // The pass counts its wait from its own clock, which ran on while it worked.
        at += pass_started.elapsed().as_millis() as u64;
        let AppWakeOutcome::Due(due) = store
            .app_wakes(AppWakeOperation::Due {
                now_ms: at,
                limit: 8,
            })
            .unwrap()
        else {
            panic!("held wake")
        };
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].attempts, 0);
        let (deliver, held, _) = state
            .plan_app_delivery(due, at, |w| (w.owner_id.clone(), w.installation_id.clone()))
            .await
            .unwrap();
        assert!(deliver.is_empty());
        for (wake, settle) in held {
            assert_eq!(
                settle,
                Settle::Postponed(at + 60_000),
                "quarantine uses the long stopped-work wait"
            );
            store
                .app_wakes(AppWakeOperation::Postponed {
                    wake,
                    until_ms: at + 60_000,
                })
                .unwrap();
        }
        assert_eq!(
            observations.lock().unwrap().len(),
            4,
            "quarantine must not restart the worker"
        );
    }
    let held = counts(&state);
    assert!(!control.is_app_dormant("alice", "installed"));
    assert_eq!((held.pending, held.failed, held.delivered), (1, 0, 4));
    let recovered_at = at + 60_000;
    let due = held_inbox(&store, recovered_at);
    assert_eq!(due.len(), 1);
    assert_eq!(
        due[0].attempts, 0,
        "quarantine must not consume delivery attempts"
    );
    control
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    wait(|| control.active_app_lease("alice", "installed").is_some()).await;
    let AppWakeOutcome::Due(due) = store
        .app_wakes(AppWakeOperation::Due {
            now_ms: recovered_at,
            limit: 8,
        })
        .unwrap()
    else {
        panic!("recovered wake")
    };
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].attempts, 0);
    control
        .active_app_lease("alice", "installed")
        .unwrap()
        .deliver_wake(&due[0].wake, true, false, Duration::from_secs(5))
        .await
        .unwrap();
    store
        .app_wakes(AppWakeOperation::Delivered(due[0].clone()))
        .unwrap();
    assert_eq!(
        store
            .app_wakes(AppWakeOperation::Due {
                now_ms: recovered_at + 60_000,
                limit: 8
            })
            .unwrap(),
        AppWakeOutcome::Due(Vec::new())
    );
    state.app_inbox_pass(recovered_at).await;
    assert_eq!(
        (
            counts(&state).pending,
            counts(&state).failed,
            counts(&state).delivered
        ),
        (0, 0, 5)
    );
    assert!(state
        .accept_app_inbox_occurrence(
            "alice",
            "installed",
            "crash",
            "control",
            json!({"text":"kept"})
        )
        .await
        .unwrap());
    state.app_inbox_pass(recovered_at + 60_000).await;
    let frames: Vec<_> = observations
        .lock()
        .unwrap()
        .iter()
        .flat_map(|o| o.lifecycle_frames().unwrap())
        .collect();
    assert_eq!(frames.iter().filter(|f| f["method"] == "events.deliver" && f["params"]["occurrence_id"] == "control").count(), 1);
    assert_eq!(
        frames
            .iter()
            .filter(|f| f["method"] == "schedule.wake" && f["params"]["id"] == "held-wake")
            .count(),
        1
    );
    assert_eq!(counts(&state).delivered, 5);
    assert_eq!(
        store
            .app_worker_status("alice", "installed")
            .unwrap()
            .unwrap()
            .failures,
        0
    );
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(observations
        .lock()
        .unwrap()
        .iter()
        .all(|o| o.was_reaped() && o.lease_was_dropped()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbox_backpressure_refuses_oversized_holds_full_for_retry_and_redelivers_once_after_drain()
{
    let config = DaemonConfig::for_tests();
    let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
    let kernel_id = config.daemon_id.clone();
    let environment_id = "env-test".to_string();
    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    let (bytes, publisher) = fixture_inbox_installation(&store, "local");
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &package,
            &bytes,
            StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
    let state = router.runtime_state();
    let route = InboxRoute {
        route_id: "gen-route".into(),
        owner_id: "local".into(),
        installation_id: "installed".into(),
        event_name: "received".into(),
        source_event_type: "dev.chariox.dummy/incoming".into(),
        source_event_version: 1,
        active: true,
        paused: false,
        app_managed: false,
        source: Some(InboxSource {
            generator_id: "dev.chariox.dummy".into(),
            connection_id: "conn-1".into(),
            connection_scope: "default".into(),
            filter_json: "null".into(),
            payload_schema_json: None,
            manifest_digest: None,
        }),
    };
    store
        .app_inbox(AppInboxOperation::CreateRoute {
            route: route.clone(),
            now_ms: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    state
        .event_connection_registry()
        .upsert(
            "local",
            "00000000000000000000000000000001",
            chariox_event_protocol::AegsConnectionSummary {
                generator_id: "dev.chariox.dummy".into(),
                connection_id: "conn-1".into(),
                status: chariox_event_protocol::AegsConnectionStatus::Ready,
                metadata: serde_json::json!({}),
                expires_at_ms: None,
                updated_at_ms: 1,
            },
        )
        .unwrap();
    let resumes = state
        .event_delivery_resumes(&kernel_id, &environment_id)
        .unwrap();
    let binding_id = resumes
        .iter()
        .flat_map(|env| env.routes.iter())
        .find(|r| r.binding_id.starts_with("app-route-"))
        .expect("bound app route")
        .binding_id
        .clone();

    let make_delivery = |occ: &str, text: String| chariox_event_protocol::EventDeliveryEnvelope {
        delivery_id: format!("del-{occ}"),
        binding_id: binding_id.clone(),
        event_type: "dev.chariox.dummy/incoming".into(),
        event_type_version: 1,
        occurrence_id: occ.into(),
        occurred_at: "2026-12-02T00:00:00Z".into(),
        prompt: text,
        data: None,
        artifacts: Vec::new(),
        metadata: serde_json::Value::Null,
        reply_context: None,
        expires_at_ms: u64::MAX,
    };

    // 1. Oversized payload is permanently refused and acknowledged (Ok), never counted as overflow.
    let huge = make_delivery(
        "occ-huge",
        "x".repeat(chariox_app_runtime::app_inbox::MAX_PAYLOAD_BYTES + 64),
    );
    let oversized_result = tokio::task::spawn_blocking({
        let state = state.clone();
        let kernel_id = kernel_id.clone();
        let environment_id = environment_id.clone();
        move || state.accept_app_event_delivery(huge, &kernel_id, &environment_id)
    })
    .await
    .unwrap();
    assert!(
        oversized_result.is_ok(),
        "oversized payload must be permanently refused and acked: {oversized_result:?}"
    );

    // 2. Fill the durable inbox to MAX_PENDING (simulating a saturated backlog).
    let now_ms = crate::session::unix_epoch_ms();
    for i in 0..chariox_app_runtime::app_inbox::MAX_PENDING {
        store
            .app_inbox(AppInboxOperation::Accept {
                owner: "local".into(),
                installation: "installed".into(),
                route_id: "gen-route".into(),
                occurrence_id: format!("fill-{i}"),
                payload: json!({"text": format!("msg-{i}")}),
                generation: 1,
                now_ms,
            })
            .unwrap();
    }

    // 3. Next external delivery hits explicit backpressure (Err -> unacknowledged for retry)
    //    and records visible overflow metrics on the route summary.
    let overflow_delivery = make_delivery("occ-backpressure", "held for retry".into());
    let backpressure_result = tokio::task::spawn_blocking({
        let state = state.clone();
        let kernel_id = kernel_id.clone();
        let environment_id = environment_id.clone();
        let delivery = overflow_delivery.clone();
        move || state.accept_app_event_delivery(delivery, &kernel_id, &environment_id)
    })
    .await
    .unwrap();
    assert!(
        backpressure_result
            .as_ref()
            .is_err_and(|msg| msg.contains("backpressure")),
        "full inbox must leave delivery unacknowledged with explicit backpressure: {backpressure_result:?}"
    );

    let LocalDaemonResponse::AppInboxRoutes { routes: listed, .. } = state
        .app_inbox_request(
            "local".into(),
            "installed".into(),
            LocalDaemonRequest::ListAppInboxRoutes(crate::local::AppWorkerRequest {
                installation_id: "installed".into(),
            }),
        )
        .await
        .unwrap()
    else {
        panic!("expected AppInboxRoutes response");
    };
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].pending,
        chariox_app_runtime::app_inbox::MAX_PENDING as u64
    );
    assert_eq!(listed[0].overflow_rejected, 1);
    assert!(listed[0].last_overflow_at_ms.is_some());

    // 4. Drain one pending occurrence -> redeliver the previously unacknowledged occurrence -> accepted once.
    let AppInboxOutcome::Due(due) = store
        .app_inbox(AppInboxOperation::Due {
            now_ms: now_ms + 1,
            limit: 1,
        })
        .unwrap()
    else {
        panic!("expected due items");
    };
    assert_eq!(due.len(), 1);
    store
        .app_inbox(AppInboxOperation::Delivered {
            sequence: due[0].sequence,
            generation: 1,
        })
        .unwrap();

    let redelivered = tokio::task::spawn_blocking({
        let state = state.clone();
        let kernel_id = kernel_id.clone();
        let environment_id = environment_id.clone();
        let delivery = overflow_delivery.clone();
        move || state.accept_app_event_delivery(delivery, &kernel_id, &environment_id)
    })
    .await
    .unwrap();
    assert!(
        redelivered.is_ok(),
        "redelivery after drain must succeed and ack: {redelivered:?}"
    );

    // 5. Replaying the same occurrence is idempotently deduplicated (never double-enqueued).
    let duplicate = tokio::task::spawn_blocking({
        let state = state.clone();
        let kernel_id = kernel_id.clone();
        let environment_id = environment_id.clone();
        move || state.accept_app_event_delivery(overflow_delivery, &kernel_id, &environment_id)
    })
    .await
    .unwrap();
    assert!(duplicate.is_ok());

    let LocalDaemonResponse::AppInboxRoutes {
        routes: final_routes,
        ..
    } = state
        .app_inbox_request(
            "local".into(),
            "installed".into(),
            LocalDaemonRequest::ListAppInboxRoutes(crate::local::AppWorkerRequest {
                installation_id: "installed".into(),
            }),
        )
        .await
        .unwrap()
    else {
        panic!("expected AppInboxRoutes response");
    };
    assert_eq!(final_routes[0].delivered, 1);
    assert_eq!(
        final_routes[0].pending,
        chariox_app_runtime::app_inbox::MAX_PENDING as u64
    );
    assert_eq!(final_routes[0].overflow_rejected, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_item_page_crossing_both_deadlines_delivers_first_and_never_invokes_second() {
    let config = DaemonConfig::for_tests();
    let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    let control = app.app_control_service();
    let observations = control.lifecycle().fixture_inbox_workers();
    let (bytes, publisher) = fixture_inbox_installation(&store, "alice");
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &package,
            &bytes,
            StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
    let state = router.runtime_state();
    store
        .app_inbox(AppInboxOperation::CreateRoute {
            route: InboxRoute {
                route_id: "deadline".into(),
                owner_id: "alice".into(),
                installation_id: "installed".into(),
                event_name: "received".into(),
                source_event_type: "fixture.deadline".into(),
                source_event_version: 1,
                active: true,
                paused: false,
                app_managed: false,
                source: None,
            },
            now_ms: 1_000,
        })
        .unwrap();
    control
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    wait(|| control.active_app_lease("alice", "installed").is_some()).await;

    // Phase 1: two-item page driven by the pass's own clock (synthetic epoch decoupled from
    // wall time) so host load before item 1 is claimed can never expire it prematurely.
    // Once item 1 is dispatched, the clock crosses both items' shared deadline so item 1
    // finishes and settles delivered while item 2 expires at claim without starting.
    let pass_now_1 = 1_000_000u64;
    let deadline = pass_now_1 + 60_000;
    for (occ, text) in [("occ-1", "slow"), ("occ-2", "must-not-run")] {
        store
            .app_inbox(AppInboxOperation::Accept {
                owner: "alice".into(),
                installation: "installed".into(),
                route_id: "deadline".into(),
                occurrence_id: occ.into(),
                payload: json!({"text": text}),
                generation: 1,
                now_ms: pass_now_1,
            })
            .unwrap();
    }
    {
        let db = rusqlite::Connection::open(store.path()).unwrap();
        db.execute(
            "UPDATE app_inbox SET expires_at_ms=?1 WHERE state='accepted'",
            [deadline as i64],
        )
        .unwrap();
    }

    let phase1_samples = Arc::new(AtomicUsize::new(0));
    let phase1_clock = AppInboxClock::from_fn({
        let samples = Arc::clone(&phase1_samples);
        move || {
            // Samples 0..4 cover Due, plan_app_delivery, ClaimDelivery(occ-1), and dispatch(occ-1);
            // once occ-1 is dispatched, subsequent samples (settle + ClaimDelivery(occ-2)) are past deadline.
            if samples.fetch_add(1, Ordering::AcqRel) < 4 {
                pass_now_1
            } else {
                deadline + 1
            }
        }
    });
    state.app_inbox_pass_with_clock(phase1_clock).await;

    let phase1 = counts(&state);
    assert_eq!(phase1.delivered, 1, "item 1 must settle delivered");
    assert_eq!(phase1.expired, 1, "item 2 must expire without starting");
    assert_eq!(phase1.pending, 0);

    let frames = || -> Vec<serde_json::Value> {
        observations
            .lock()
            .unwrap()
            .iter()
            .flat_map(|o| o.lifecycle_frames().unwrap())
            .collect()
    };
    let delivered_frames = frames();
    assert_eq!(
        delivered_frames
            .iter()
            .filter(|f| f["method"] == "events.deliver" && f["params"]["occurrence_id"] == "occ-1")
            .count(),
        1,
        "item 1 must be invoked exactly once"
    );
    assert_eq!(
        delivered_frames
            .iter()
            .filter(|f| f["method"] == "events.deliver" && f["params"]["occurrence_id"] == "occ-2")
            .count(),
        0,
        "expired item 2 must NEVER invoke a handler"
    );

    // Phase 2: full inbox at capacity where a concurrent Accept arrives past the deadline while
    // item 1 (`cap-1`) is claimed and in-flight; item 1 stays protected and settles delivered,
    // while unclaimed `cap-2` expires and is never invoked.
    let pass_now_2 = 2_000_000u64;
    let deadline_2 = pass_now_2 + 60_000;
    store
        .app_inbox(AppInboxOperation::Accept {
            owner: "alice".into(),
            installation: "installed".into(),
            route_id: "deadline".into(),
            occurrence_id: "cap-1".into(),
            payload: json!({"text": "slow"}),
            generation: 1,
            now_ms: pass_now_2,
        })
        .unwrap();
    store
        .app_inbox(AppInboxOperation::Accept {
            owner: "alice".into(),
            installation: "installed".into(),
            route_id: "deadline".into(),
            occurrence_id: "cap-2".into(),
            payload: json!({"text": "must-not-run"}),
            generation: 1,
            now_ms: pass_now_2,
        })
        .unwrap();
    for i in 2..chariox_app_runtime::app_inbox::MAX_PENDING {
        store
            .app_inbox(AppInboxOperation::Accept {
                owner: "alice".into(),
                installation: "installed".into(),
                route_id: "deadline".into(),
                occurrence_id: format!("cap-fill-{i}"),
                payload: json!({"text": format!("fill-{i}")}),
                generation: 1,
                now_ms: pass_now_2,
            })
            .unwrap();
    }
    {
        let db = rusqlite::Connection::open(store.path()).unwrap();
        db.execute(
            "UPDATE app_inbox SET expires_at_ms=?1 WHERE state='accepted'",
            [deadline_2 as i64],
        )
        .unwrap();
    }

    let phase2_now = Arc::new(AtomicU64::new(pass_now_2));
    let phase2_samples = Arc::new(AtomicUsize::new(0));
    let phase2_clock = AppInboxClock::from_fn({
        let now = Arc::clone(&phase2_now);
        let samples = Arc::clone(&phase2_samples);
        move || {
            if samples.fetch_add(1, Ordering::AcqRel) < 4 {
                now.load(Ordering::Acquire)
            } else {
                deadline_2 + 50
            }
        }
    });
    let pass_task = tokio::spawn({
        let state = state.clone();
        async move { state.app_inbox_pass_with_clock(phase2_clock).await }
    });
    // Wait until the real worker has recorded `cap-1` (right before its 200ms handler sleep),
    // guaranteeing `cap-1` is claimed and in-flight when the capacity Accept arrives past `deadline_2`.
    wait(|| {
        frames()
            .iter()
            .any(|f| f["method"] == "events.deliver" && f["params"]["occurrence_id"] == "cap-1")
    })
    .await;
    phase2_now.store(deadline_2 + 50, Ordering::Release);
    store
        .app_inbox(AppInboxOperation::Accept {
            owner: "alice".into(),
            installation: "installed".into(),
            route_id: "deadline".into(),
            occurrence_id: "fresh-while-cap1-in-flight".into(),
            payload: json!({"text": "fresh"}),
            generation: 1,
            now_ms: deadline_2 + 50,
        })
        .unwrap();
    pass_task.await.unwrap();

    let phase2 = counts(&state);
    assert_eq!(phase2.delivered, 2, "cap-1 must settle delivered");
    assert_eq!(
        phase2.expired,
        1 + (chariox_app_runtime::app_inbox::MAX_PENDING - 1) as u64,
        "cap-2 and all other unclaimed overdue rows must expire"
    );
    assert_eq!(
        phase2.pending, 1,
        "fresh-while-cap1-in-flight remains pending"
    );
    let final_frames = frames();
    assert_eq!(
        final_frames
            .iter()
            .filter(|f| f["method"] == "events.deliver" && f["params"]["occurrence_id"] == "cap-1")
            .count(),
        1
    );
    assert_eq!(
        final_frames
            .iter()
            .filter(|f| f["method"] == "events.deliver" && f["params"]["occurrence_id"] == "cap-2")
            .count(),
        0,
        "expired cap-2 must NEVER invoke a handler even after capacity expiry"
    );

    control.lifecycle().shutdown_blocking().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transient_settlement_failure_retries_settlement_without_reinvoking_handler() {
    let config = DaemonConfig::for_tests();
    let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    let control = app.app_control_service();
    let observations = control.lifecycle().fixture_inbox_workers();
    let (bytes, publisher) = fixture_inbox_installation(&store, "alice");
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &package,
            &bytes,
            StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
    let state = router.runtime_state();
    let now_ms = crate::session::unix_epoch_ms();
    store
        .app_inbox(AppInboxOperation::CreateRoute {
            route: InboxRoute {
                route_id: "settle-retry".into(),
                owner_id: "alice".into(),
                installation_id: "installed".into(),
                event_name: "received".into(),
                source_event_type: "fixture.settle".into(),
                source_event_version: 1,
                active: true,
                paused: false,
                app_managed: false,
                source: None,
            },
            now_ms,
        })
        .unwrap();
    control
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    wait(|| control.active_app_lease("alice", "installed").is_some()).await;

    // 1. Delivered settlement transiently fails on pass 1, then completes on pass 2 without re-invoking the handler.
    store
        .app_inbox(AppInboxOperation::Accept {
            owner: "alice".into(),
            installation: "installed".into(),
            route_id: "settle-retry".into(),
            occurrence_id: "occ-settle-1".into(),
            payload: json!({"text": "once"}),
            generation: 1,
            now_ms,
        })
        .unwrap();
    state
        .owned
        .pending_app_inbox_settlements
        .fail_next_settlements
        .store(1, std::sync::atomic::Ordering::Release);

    let (wants_rerun_1, _) = state.app_inbox_pass(crate::session::unix_epoch_ms()).await;
    assert!(
        wants_rerun_1,
        "failed settlement must signal rerun on next pump pass"
    );
    assert!(state.owned.pending_app_inbox_settlements.has_pending());
    let after_pass_1 = counts(&state);
    assert_eq!(after_pass_1.delivered, 0);
    assert_eq!(after_pass_1.pending, 1);

    let count_deliveries = |occ: &str| -> usize {
        observations
            .lock()
            .unwrap()
            .iter()
            .flat_map(|o| o.lifecycle_frames().unwrap())
            .filter(|f| f["method"] == "events.deliver" && f["params"]["occurrence_id"] == occ)
            .count()
    };
    assert_eq!(count_deliveries("occ-settle-1"), 1);

    // Pass 2 flushes the queued Delivered settlement without invoking the handler again.
    let (wants_rerun_2, _) = state.app_inbox_pass(crate::session::unix_epoch_ms()).await;
    assert!(!wants_rerun_2);
    assert!(!state.owned.pending_app_inbox_settlements.has_pending());
    let after_pass_2 = counts(&state);
    assert_eq!(after_pass_2.delivered, 1);
    assert_eq!(after_pass_2.pending, 0);
    assert_eq!(
        count_deliveries("occ-settle-1"),
        1,
        "retried settlement must never re-invoke the handler"
    );

    // 2. Schema-mismatch (Undeliverable) settlement also recovers across a transient failure.
    let AppInboxOutcome::Accepted(Accepted::New(bad_seq)) = store
        .app_inbox(AppInboxOperation::Accept {
            owner: "alice".into(),
            installation: "installed".into(),
            route_id: "settle-retry".into(),
            occurrence_id: "occ-undeliverable-1".into(),
            payload: json!({"text": "stale"}),
            generation: 1,
            now_ms,
        })
        .unwrap()
    else {
        panic!("expected new occurrence for undeliverable retry test");
    };
    state
        .owned
        .pending_app_inbox_settlements
        .fail_next_settlements
        .store(1, std::sync::atomic::Ordering::Release);
    assert!(
        !state
            .settle_app_inbox_item(
                bad_seq,
                PendingInboxSettlement::Undeliverable {
                    now_ms: crate::session::unix_epoch_ms(),
                },
            )
            .await
    );
    assert!(state.owned.pending_app_inbox_settlements.has_pending());

    let _ = state.app_inbox_pass(crate::session::unix_epoch_ms()).await;
    assert!(!state.owned.pending_app_inbox_settlements.has_pending());
    let final_counts = counts(&state);
    assert_eq!(final_counts.failed, 1);
    assert_eq!(final_counts.pending, 0);
    assert_eq!(count_deliveries("occ-undeliverable-1"), 0);

    control.lifecycle().shutdown_blocking().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_claim_and_generation_validation_crossing_deadline_expire_before_handler_start() {
    let config = DaemonConfig::for_tests();
    let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    let control = app.app_control_service();
    let observations = control.lifecycle().fixture_inbox_workers();
    let (bytes, publisher) = fixture_inbox_installation(&store, "alice");
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &package,
            &bytes,
            StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
    let state = router.runtime_state();
    store
        .app_inbox(AppInboxOperation::CreateRoute {
            route: InboxRoute {
                route_id: "claim-clock".into(),
                owner_id: "alice".into(),
                installation_id: "installed".into(),
                event_name: "received".into(),
                source_event_type: "fixture.clock".into(),
                source_event_version: 1,
                active: true,
                paused: false,
                app_managed: false,
                source: None,
            },
            now_ms: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    control
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    wait(|| control.active_app_lease("alice", "installed").is_some()).await;

    // 1. A queued ClaimDelivery whose deadline passes before execution inside the durable writer
    //    is refused and expired by the writer's clock sample (not claimed with a stale timestamp).
    let base_now = chariox_app_runtime::app_inbox::PENDING_LIFETIME_MS + 3_000_000;
    let deadline_1 = base_now + 60_000;
    let clock_1_now = Arc::new(AtomicU64::new(base_now));
    let clock_1 = AppInboxClock::from_fn({
        let now = Arc::clone(&clock_1_now);
        move || now.load(Ordering::Acquire)
    });
    let AppInboxOutcome::Accepted(Accepted::New(queued_seq)) = store
        .app_inbox(AppInboxOperation::Accept {
            owner: "alice".into(),
            installation: "installed".into(),
            route_id: "claim-clock".into(),
            occurrence_id: "occ-queued-claim".into(),
            payload: json!({"text": "stale-claim"}),
            generation: 1,
            now_ms: deadline_1.saturating_sub(chariox_app_runtime::app_inbox::PENDING_LIFETIME_MS),
        })
        .unwrap()
    else {
        panic!("expected new occurrence");
    };
    clock_1_now.store(deadline_1 + 1, Ordering::Release);
    let outcome = store
        .app_inbox(AppInboxOperation::ClaimDelivery {
            sequence: queued_seq,
            clock: clock_1,
        })
        .unwrap();
    assert_eq!(
        outcome,
        AppInboxOutcome::Claimed(None),
        "writer clock sample must refuse and expire a claim that crossed its deadline"
    );
    assert_eq!(counts(&state).expired, 1);

    // 2. Generation/schema validation runs BEFORE claiming; if the clock crosses the deadline
    //    before ClaimDelivery executes, the claim expires the row and never invokes the worker.
    let pass_now = chariox_app_runtime::app_inbox::PENDING_LIFETIME_MS + 4_000_000;
    let deadline_2 = pass_now + 60_000;
    let AppInboxOutcome::Accepted(Accepted::New(gen_seq)) = store
        .app_inbox(AppInboxOperation::Accept {
            owner: "alice".into(),
            installation: "installed".into(),
            route_id: "claim-clock".into(),
            occurrence_id: "occ-gen-deadline".into(),
            payload: json!({"text": "slow-validate"}),
            generation: 1,
            now_ms: deadline_2.saturating_sub(chariox_app_runtime::app_inbox::PENDING_LIFETIME_MS),
        })
        .unwrap()
    else {
        panic!("expected new occurrence for generation validation check");
    };
    // Simulate an occurrence admitted under an older generation (0 vs live 1) so `still_accepted` runs.
    let db = rusqlite::Connection::open(store.path()).unwrap();
    db.execute(
        "UPDATE app_inbox SET accepted_generation=0 WHERE sequence=?1",
        [gen_seq],
    )
    .unwrap();
    drop(db);

    let phase2_samples = Arc::new(AtomicUsize::new(0));
    let clock_2 = AppInboxClock::from_fn({
        let samples = Arc::clone(&phase2_samples);
        move || {
            // Samples 0..2 cover Due and plan_app_delivery; sample 2 is ClaimDelivery inside the
            // durable writer after `still_accepted` finishes.
            if samples.fetch_add(1, Ordering::AcqRel) < 2 {
                pass_now
            } else {
                deadline_2 + 1
            }
        }
    });
    state.app_inbox_pass_with_clock(clock_2).await;

    // 3. Production AppInboxClock::live advances monotonically and never lags wall time.
    let wall_now = crate::session::unix_epoch_ms();
    let live_clock = AppInboxClock::live(wall_now);
    assert!(live_clock.now_ms() >= wall_now);
    let future_base = wall_now.saturating_add(60_000);
    assert!(AppInboxClock::live(future_base).now_ms() >= future_base);

    let final_counts = counts(&state);
    assert_eq!(final_counts.delivered, 0);
    assert_eq!(final_counts.expired, 2);
    assert_eq!(final_counts.pending, 0);
    let deliveries: usize = observations
        .lock()
        .unwrap()
        .iter()
        .flat_map(|o| o.lifecycle_frames().unwrap())
        .filter(|f| f["method"] == "events.deliver")
        .count();
    assert_eq!(
        deliveries, 0,
        "expired occurrences must never start a handler"
    );

    control.lifecycle().shutdown_blocking().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saturated_pending_settlements_blocks_new_claims_until_writer_recovers() {
    let config = DaemonConfig::for_tests();
    let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    let control = app.app_control_service();
    let observations = control.lifecycle().fixture_inbox_workers();
    let (bytes, publisher) = fixture_inbox_installation(&store, "alice");
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &package,
            &bytes,
            StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
    let state = router.runtime_state();
    let now_ms = crate::session::unix_epoch_ms();
    store
        .app_inbox(AppInboxOperation::CreateRoute {
            route: InboxRoute {
                route_id: "cap-retry".into(),
                owner_id: "alice".into(),
                installation_id: "installed".into(),
                event_name: "received".into(),
                source_event_type: "fixture.cap".into(),
                source_event_version: 1,
                active: true,
                paused: false,
                app_managed: false,
                source: None,
            },
            now_ms,
        })
        .unwrap();
    control
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    wait(|| control.active_app_lease("alice", "installed").is_some()).await;

    let AppInboxOutcome::Accepted(Accepted::New(_seq_at_cap)) = store
        .app_inbox(AppInboxOperation::Accept {
            owner: "alice".into(),
            installation: "installed".into(),
            route_id: "cap-retry".into(),
            occurrence_id: "occ-at-cap".into(),
            payload: json!({"text": "first"}),
            generation: 1,
            now_ms,
        })
        .unwrap()
    else {
        panic!("expected new occ-at-cap");
    };
    let AppInboxOutcome::Accepted(Accepted::New(seq_blocked)) = store
        .app_inbox(AppInboxOperation::Accept {
            owner: "alice".into(),
            installation: "installed".into(),
            route_id: "cap-retry".into(),
            occurrence_id: "occ-blocked".into(),
            payload: json!({"text": "second"}),
            generation: 1,
            now_ms,
        })
        .unwrap()
    else {
        panic!("expected new occ-blocked");
    };

    // Pre-fill MAX_PENDING_INBOX_SETTLEMENTS - 1 failed settlement entries so only 1 slot remains.
    let prefilled = MAX_PENDING_INBOX_SETTLEMENTS - 1;
    for i in 1..=prefilled {
        state.owned.pending_app_inbox_settlements.record_failed(
            -(i as i64),
            PendingInboxSettlement::Delivered { generation: 1 },
        );
    }
    assert_eq!(state.owned.pending_app_inbox_settlements.len(), prefilled);

    // Pass 1: flush fails for all 255 prefilled entries, then `occ-at-cap` consumes the last
    // retry slot (256/256) when its settlement fails, so `occ-blocked` MUST NOT be claimed!
    state
        .owned
        .pending_app_inbox_settlements
        .fail_next_settlements
        .store(
            MAX_PENDING_INBOX_SETTLEMENTS,
            std::sync::atomic::Ordering::Release,
        );
    let (wants_rerun_1, _) = state.app_inbox_pass(crate::session::unix_epoch_ms()).await;
    assert!(wants_rerun_1);
    assert_eq!(
        state.owned.pending_app_inbox_settlements.len(),
        MAX_PENDING_INBOX_SETTLEMENTS
    );

    let count_deliveries = |occ: &str| -> usize {
        observations
            .lock()
            .unwrap()
            .iter()
            .flat_map(|o| o.lifecycle_frames().unwrap())
            .filter(|f| f["method"] == "events.deliver" && f["params"]["occurrence_id"] == occ)
            .count()
    };
    let in_flight_of = |seq: i64| -> i64 {
        let db = rusqlite::Connection::open(store.path()).unwrap();
        db.query_row(
            "SELECT in_flight FROM app_inbox WHERE sequence=?1",
            [seq],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(count_deliveries("occ-at-cap"), 1);
    assert_eq!(count_deliveries("occ-blocked"), 0);
    assert_eq!(
        in_flight_of(seq_blocked),
        0,
        "occ-blocked must not be claimed once settlement retry queue reaches capacity"
    );

    // Pass 2 while writer is still failing: saturated queue refuses to claim any new work.
    state
        .owned
        .pending_app_inbox_settlements
        .fail_next_settlements
        .store(
            MAX_PENDING_INBOX_SETTLEMENTS,
            std::sync::atomic::Ordering::Release,
        );
    let (wants_rerun_2, _) = state.app_inbox_pass(crate::session::unix_epoch_ms()).await;
    assert!(wants_rerun_2);
    assert_eq!(
        state.owned.pending_app_inbox_settlements.len(),
        MAX_PENDING_INBOX_SETTLEMENTS
    );
    assert_eq!(count_deliveries("occ-blocked"), 0);
    assert_eq!(in_flight_of(seq_blocked), 0);

    // Pass 3 after writer recovers: all 256 pending settlements drain (settling `occ-at-cap`
    // without re-invoking its handler), then `occ-blocked` is claimed and delivered once!
    let _ = state.app_inbox_pass(crate::session::unix_epoch_ms()).await;
    assert_eq!(state.owned.pending_app_inbox_settlements.len(), 0);
    let final_counts = counts(&state);
    assert_eq!(final_counts.delivered, 2);
    assert_eq!(final_counts.pending, 0);
    assert_eq!(count_deliveries("occ-at-cap"), 1);
    assert_eq!(count_deliveries("occ-blocked"), 1);

    control.lifecycle().shutdown_blocking().unwrap();
}

async fn setup_row_3148_app() -> (
    Scratch,
    DaemonConfig,
    CommandRouter,
    KernelRuntimeState,
    crate::durable_state::DurableKernelStateStore,
    crate::runtime::app_control::AppControlService,
) {
    let config = DaemonConfig::for_tests();
    let scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
    let app = DaemonApp::bootstrap(config.clone()).unwrap();
    let store = app.durable_state_store();
    let control = app.app_control_service();
    let _observations = control.lifecycle().fixture_inbox_workers();
    let (bytes, publisher) = fixture_inbox_installation(&store, "alice");
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &package,
            &bytes,
            StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
    let state = router.runtime_state();
    store
        .app_inbox(AppInboxOperation::CreateRoute {
            route: InboxRoute {
                route_id: "crash".into(),
                owner_id: "alice".into(),
                installation_id: "installed".into(),
                event_name: "received".into(),
                source_event_type: "fixture.crash".into(),
                source_event_version: 1,
                active: true,
                paused: false,
                app_managed: false,
                source: None,
            },
            now_ms: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    control
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    wait(|| control.active_app_lease("alice", "installed").is_some()).await;
    (scratch, config, router, state, store, control)
}

static ROW_3148_HOT_RELOAD_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3148_real_stop_marks_exiting_worker_stopped_and_recovers_awake() {
    let _hot_reload_guard = ROW_3148_HOT_RELOAD_LOCK.lock().await;
    let (_scratch, config, router, state, store, control) = setup_row_3148_app().await;
    assert!(!crate::hot_reload::handing_over());
    // Real kernel stop begins at mark_shutting_down(), well before shutdown_blocking().
    state.mark_shutting_down();
    assert!(
        control.active_app_lease("alice", "installed").is_none(),
        "real stop must immediately mark App workers as stopping"
    );
    wait(|| !control.lifecycle().has_pending_owner("alice", "installed")).await;
    control.lifecycle().shutdown_blocking().unwrap();
    let stopped = store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert_eq!(
        stopped.phase,
        crate::durable_state::app_worker_lifecycle::WorkerPhase::Stopped
    );
    assert!(stopped.desired_running);
    assert!(!stopped.dormant);
    assert_eq!(stopped.failure, None);
    assert_eq!(stopped.failures, 0);

    // After restart, an App that was awake before wakes on its own without anybody touching it.
    drop(control);
    drop(state);
    drop(router);
    drop(store);
    let restarted_app = DaemonApp::bootstrap(config).unwrap();
    let restarted_store = restarted_app.durable_state_store();
    let restarted_control = restarted_app.app_control_service();
    let _restarted_observations = restarted_control.lifecycle().fixture_inbox_workers();
    restarted_control
        .lifecycle()
        .schedule_recovery(tokio::runtime::Handle::current());
    wait(|| {
        restarted_control
            .active_app_lease("alice", "installed")
            .is_some()
    })
    .await;
    let awake = restarted_store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert_eq!(
        awake.phase,
        crate::durable_state::app_worker_lifecycle::WorkerPhase::Running
    );
    assert_eq!(awake.failures, 0);
    restarted_control.lifecycle().shutdown_blocking().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3148_hot_reload_handover_keeps_running_apps_alive_through_mark_shutting_down() {
    let _hot_reload_guard = ROW_3148_HOT_RELOAD_LOCK.lock().await;
    let (_scratch, _config, _router, state, store, control) = setup_row_3148_app().await;
    let _prepared = crate::hot_reload::PreparedForTests::new();
    assert!(crate::hot_reload::handing_over());
    state.mark_shutting_down();
    assert!(
        control.active_app_lease("alice", "installed").is_some(),
        "hot reload handover must not mark running Apps as stopped"
    );
    assert!(control.lifecycle().has_pending_owner("alice", "installed"));
    assert_eq!(
        store
            .app_worker_status("alice", "installed")
            .unwrap()
            .unwrap()
            .phase,
        crate::durable_state::app_worker_lifecycle::WorkerPhase::Running
    );
    state
        .accept_app_inbox_occurrence(
            "alice",
            "installed",
            "crash",
            "hot-reload-still-alive",
            json!({"text":"ok"}),
        )
        .await
        .unwrap();
    state.app_inbox_pass(crate::session::unix_epoch_ms()).await;
    wait(|| counts(&state).delivered == 1).await;
    drop(_prepared);
    control.lifecycle().shutdown_blocking().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3148_real_crash_before_planned_stop_stays_failed_and_counted() {
    let _hot_reload_guard = ROW_3148_HOT_RELOAD_LOCK.lock().await;
    let (_scratch, _config, _router, state, store, control) = setup_row_3148_app().await;
    // Crash the running worker, then immediately trigger a planned kernel stop in the same second.
    state
        .accept_app_inbox_occurrence(
            "alice",
            "installed",
            "crash",
            "crash-before-stop",
            json!({"text":"crash"}),
        )
        .await
        .unwrap();
    state.app_inbox_pass(crate::session::unix_epoch_ms()).await;
    wait(|| control.active_app_lease("alice", "installed").is_none()).await;
    state.mark_shutting_down();
    control.lifecycle().shutdown_blocking().unwrap();
    let failed = store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert_eq!(
        failed.phase,
        crate::durable_state::app_worker_lifecycle::WorkerPhase::Failed,
        "a real crash just before a planned stop must stay Failed"
    );
    assert!(failed.failure.is_some());
    assert_eq!(failed.failures, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3148_idle_sleep_preserves_dormant_actions_and_wakes_on_arrival() {
    let (_scratch, _config, _router, state, store, control) = setup_row_3148_app().await;
    let catalog = control
        .active_app_lease("alice", "installed")
        .unwrap()
        .catalog()
        .clone();
    control
        .lifecycle()
        .idle_stop_blocking("alice", catalog, || true)
        .unwrap();
    let asleep = store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert_eq!(
        asleep.phase,
        crate::durable_state::app_worker_lifecycle::WorkerPhase::Stopped
    );
    assert!(asleep.dormant);
    assert!(asleep.desired_running);
    assert_eq!(asleep.failure, None);
    assert_eq!(asleep.failures, 0);
    assert!(
        control.is_app_dormant("alice", "installed"),
        "idle sleep must preserve dormant actions/catalog"
    );
    // Work arriving while asleep wakes the App cleanly without any failure.
    state
        .accept_app_inbox_occurrence(
            "alice",
            "installed",
            "crash",
            "arrived-while-asleep",
            json!({"text":"ok"}),
        )
        .await
        .unwrap();
    let arrived_at = crate::session::unix_epoch_ms();
    state.app_inbox_pass(arrived_at).await;
    wait(|| control.active_app_lease("alice", "installed").is_some()).await;
    state
        .app_inbox_pass(arrived_at.saturating_add(START_WAIT_MS).saturating_add(1))
        .await;
    wait(|| counts(&state).delivered == 1).await;
    let awake = store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert_eq!(
        awake.phase,
        crate::durable_state::app_worker_lifecycle::WorkerPhase::Running
    );
    assert_eq!(awake.failure, None);
    assert_eq!(awake.failures, 0);
    control.lifecycle().shutdown_blocking().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3148_planned_stop_with_nonzero_worker_exit_stays_stopped_and_uncounted() {
    let _hot_reload_guard = ROW_3148_HOT_RELOAD_LOCK.lock().await;
    let (_scratch, _config, _router, state, store, control) = setup_row_3148_app().await;
    // Configure the live fixture worker to exit with code 1 when the kernel closes/stops it
    // (mirroring worker-host.mjs exiting 1 on fd3 EPIPE/ECONNRESET during a planned stop).
    state
        .accept_app_inbox_occurrence(
            "alice",
            "installed",
            "crash",
            "arm-exit1-on-stop",
            json!({"text":"exit1_on_stop"}),
        )
        .await
        .unwrap();
    state.app_inbox_pass(crate::session::unix_epoch_ms()).await;
    wait(|| counts(&state).delivered == 1).await;

    state.mark_shutting_down();
    control.lifecycle().shutdown_blocking().unwrap();

    let stopped = store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert_eq!(
        stopped.phase,
        crate::durable_state::app_worker_lifecycle::WorkerPhase::Stopped,
        "a non-zero exit (code 1) caused by a planned stop must record Stopped, not Failed"
    );
    assert_eq!(stopped.failure, None);
    assert_eq!(stopped.failures, 0);
}
