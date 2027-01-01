// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use chariox_app_runtime::worker_process::test_fixture::Mode;
use serde_json::{json, Value};

pub(super) fn setup(
    mode: Mode,
) -> (
    Scratch,
    Runtime,
    DurableKernelStateStore,
    AppControlService,
    Arc<Mutex<Vec<Observation>>>,
) {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let (control, observations) = make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(mode);
    control
        .lifecycle()
        .start_active_blocking("alice", "installed", runtime.handle().clone())
        .unwrap();
    wait(|| control.active_app_lease("alice", "installed").is_some());
    (scratch, runtime, store, control, observations)
}
fn frames(observations: &Mutex<Vec<Observation>>, worker: usize) -> Vec<Value> {
    observations.lock().unwrap()[worker]
        .lifecycle_frames()
        .unwrap()
}
fn names(frames: &[Value]) -> Vec<&str> {
    frames
        .iter()
        .map(|f| f["params"]["event"].as_str().unwrap())
        .collect()
}
fn contains(observations: &Mutex<Vec<Observation>>, worker: usize, event: &str) -> bool {
    frames(observations, worker)
        .iter()
        .any(|f| f["params"]["event"] == event)
}
fn wait_long(mut predicate: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(40);
    while !predicate() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn grant(store: &DurableKernelStateStore, connection: &str) {
    use crate::durable_state::app_connections::ConnectionGrantCommand;
    store
        .app_connection_grant(ConnectionGrantCommand::Grant {
            owner: "alice".into(),
            installation: "installed".into(),
            generator_id: "dev.chariox.slack".into(),
            connection_id: connection.into(),
            event_owner_id: "event-owner-1".into(),
            now_ms: 1,
        })
        .unwrap();
}

#[test]
fn seeded_catalog_first_start_does_not_emit_idle_resume() {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let (control, observations) = make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    control.seed_dormant("alice", "installed");
    assert!(control.is_app_dormant("alice", "installed"));
    control
        .lifecycle()
        .start_on_demand_blocking("alice", "installed", runtime.handle().clone())
        .unwrap();
    wait(|| control.active_app_lease("alice", "installed").is_some());
    assert_eq!(names(&frames(&observations, 0)), ["startup"]);
    control
        .lifecycle()
        .stop_blocking("alice", "installed")
        .unwrap();
    assert_eq!(names(&frames(&observations, 0)), ["startup", "shutdown"]);
    assert!(all_reaped(&observations));
}

#[test]
fn idle_suspends_before_dormancy_and_reactivation_resumes_before_publication() {
    let (_scratch, runtime, _store, control, observations) = setup(Mode::Lifecycle);
    let catalog = control
        .active_app_lease("alice", "installed")
        .unwrap()
        .catalog()
        .clone();
    control
        .lifecycle()
        .idle_stop_blocking("alice", catalog, || true)
        .unwrap();
    assert!(control.is_app_dormant("alice", "installed"));
    assert!(observations.lock().unwrap()[0].was_reaped());
    let old = frames(&observations, 0);
    assert_eq!(names(&old), ["startup", "suspend"]);
    assert_eq!(old[1]["params"]["data"], json!({"reason":"idle"}));
    // A slow resume is tested below; publication here requires its successful reply.
    control
        .lifecycle()
        .start_on_demand_blocking("alice", "installed", runtime.handle().clone())
        .unwrap();
    wait(|| control.active_app_lease("alice", "installed").is_some());
    assert_eq!(names(&frames(&observations, 1)), ["startup", "resume"]);
    assert!(!control.is_app_dormant("alice", "installed"));
    control
        .lifecycle()
        .stop_blocking("alice", "installed")
        .unwrap();
    assert_eq!(
        names(&frames(&observations, 1)),
        ["startup", "resume", "shutdown"]
    );
    assert!(all_reaped(&observations));
}

#[test]
fn dormant_configuration_change_precedes_resume_and_does_not_start_an_idle_worker() {
    let (_scratch, runtime, store, control, observations) = setup(Mode::Lifecycle);
    let catalog = control
        .active_app_lease("alice", "installed")
        .unwrap()
        .catalog()
        .clone();
    control
        .lifecycle()
        .idle_stop_blocking("alice", catalog, || true)
        .unwrap();
    grant(&store, "while-dormant");
    assert_eq!(observations.lock().unwrap().len(), 1);
    assert!(control.active_app_lease("alice", "installed").is_none());
    control
        .lifecycle()
        .start_on_demand_blocking("alice", "installed", runtime.handle().clone())
        .unwrap();
    wait(|| control.active_app_lease("alice", "installed").is_some());
    let received = frames(&observations, 1);
    assert_eq!(
        names(&received),
        ["startup", "configuration_change", "resume"]
    );
    assert_eq!(
        received[1]["params"]["data"]["previous"],
        json!({"connections":[]})
    );
    assert_eq!(
        received[1]["params"]["data"]["current"],
        received[2]["params"]["data"]["configuration"]
    );
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn prepare_update_flushes_old_state_before_fence_drain_and_snapshot() {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    let (control, observations, id) = local_update::installed(&store, &runtime);
    // Restart the old generation with the fixed lifecycle observer.
    control.lifecycle().stop_blocking("alice", &id).unwrap();
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    control
        .lifecycle()
        .start_active_blocking("alice", &id, runtime.handle().clone())
        .unwrap();
    wait(|| control.active_app_lease("alice", &id).is_some());
    let update = local_update::stage_update(&store, &id, "prepared_update", "1.1.0", 0);
    control
        .lifecycle()
        .start_first_blocking("alice", "prepared_update", runtime.handle().clone())
        .unwrap();
    wait(|| {
        control
            .active_app_lease("alice", &id)
            .is_some_and(|lease| lease.catalog().generation() == update.token.generation)
    });
    let old = frames(&observations, 1);
    assert_eq!(names(&old), ["startup", "prepare_update", "shutdown"]);
    assert_eq!(
        old[1]["params"]["data"],
        json!({"request_id":"prepared_update"})
    );
    assert_eq!(
        local_update::state_value(&store, "prepared").as_deref(),
        Some("true")
    );
    assert!(observations.lock().unwrap()[1].was_reaped());
    assert_eq!(
        store.get_app_installation("alice", &id).unwrap().generation,
        update.token.generation
    );
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

fn refused_preparation(mode: Mode, timeout: bool) {
    crate::test_support::isolated_env_test!();
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    let (control, observations, id) = local_update::installed(&store, &runtime);
    control.lifecycle().stop_blocking("alice", &id).unwrap();
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(mode);
    control
        .lifecycle()
        .start_active_blocking("alice", &id, runtime.handle().clone())
        .unwrap();
    wait(|| control.active_app_lease("alice", &id).is_some());
    local_update::stage_update(&store, &id, "refused_update", "1.1.0", 0);
    let before = Instant::now();
    assert_eq!(
        control.lifecycle().start_first_blocking(
            "alice",
            "refused_update",
            runtime.handle().clone()
        ),
        Err(LifecycleError::Notification)
    );
    let elapsed = before.elapsed();
    if timeout {
        assert!(
            elapsed >= Duration::from_secs(29) && elapsed < Duration::from_secs(34),
            "{elapsed:?}"
        );
    }
    wait(|| observations.lock().unwrap()[1].was_reaped());
    let old = frames(&observations, 1);
    assert_eq!(names(&old), ["startup", "prepare_update"]);
    assert_eq!(
        store
            .first_app_install_status("alice", "refused_update")
            .unwrap()
            .phase,
        InstallPhase::Failed
    );
    assert_eq!(
        store
            .first_app_install_status("alice", "refused_update")
            .unwrap()
            .failure
            .as_deref(),
        Some("app_lifecycle_notification")
    );
    let installation = store.get_app_installation("alice", &id).unwrap();
    assert_eq!(installation.generation, 1);
    assert!(!installation.admission_paused);
    assert_eq!(installation.pending_generation, None);
    // Worker reaping precedes completion of the retained owner's teardown.
    // A start during that gap correctly returns Existing; wait before requesting a fresh owner.
    wait(|| !control.lifecycle().has_pending_owner("alice", &id));
    // The old generation can be used again after its normal failed-worker backoff.
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    control
        .lifecycle()
        .start_active_blocking("alice", &id, runtime.handle().clone())
        .unwrap();
    wait(|| control.active_app_lease("alice", &id).is_some());
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}
#[test]
fn prepare_update_failure_refuses_update_without_fencing_old_data() {
    refused_preparation(Mode::LifecycleFailPrepare, false);
}
#[test]
fn prepare_update_deadline_refuses_update_and_never_overlaps_shutdown() {
    refused_preparation(Mode::LifecycleHangPrepare, true);
}

#[test]
fn suspend_deadline_terminates_worker_without_dormancy_or_shutdown_overlap() {
    let (_scratch, _runtime, store, control, observations) = setup(Mode::LifecycleHangSuspend);
    let catalog = control
        .active_app_lease("alice", "installed")
        .unwrap()
        .catalog()
        .clone();
    let before = Instant::now();
    assert_eq!(
        control
            .lifecycle()
            .idle_stop_blocking("alice", catalog, || true),
        Err(LifecycleError::Notification)
    );
    // Worker termination/reaping can be scheduled late under a full-suite load.
    // Keep the lower bound: a premature notification failure is still a bug.
    let elapsed = before.elapsed();
    assert!(
        elapsed >= Duration::from_secs(29) && elapsed < Duration::from_secs(60),
        "suspend deadline and worker cleanup took {elapsed:?}"
    );
    wait(|| all_reaped(&observations));
    assert!(!control.is_app_dormant("alice", "installed"));
    assert_eq!(names(&frames(&observations, 0)), ["startup", "suspend"]);
    wait(|| !control.lifecycle().has_pending_owner("alice", "installed"));
    assert_eq!(
        store
            .app_worker_status("alice", "installed")
            .unwrap()
            .unwrap()
            .phase,
        WorkerPhase::Failed
    );
}
#[test]
fn resume_deadline_keeps_worker_unpublished_and_never_overlaps_shutdown() {
    let (_scratch, runtime, store, control, observations) = setup(Mode::Lifecycle);
    let catalog = control
        .active_app_lease("alice", "installed")
        .unwrap()
        .catalog()
        .clone();
    control
        .lifecycle()
        .idle_stop_blocking("alice", catalog, || true)
        .unwrap();
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::LifecycleHangResume);
    let before = Instant::now();
    control
        .lifecycle()
        .start_on_demand_blocking("alice", "installed", runtime.handle().clone())
        .unwrap();
    wait(|| {
        let count = observations.lock().unwrap().len();
        count == 2 && contains(&observations, 1, "resume")
    });
    assert!(control.active_app_lease("alice", "installed").is_none());
    // Hold the final write across native reap to pin the cleanup window: the
    // process observation precedes the owner's durable Failed transition.
    let mut writer = rusqlite::Connection::open(store.path()).unwrap();
    writer.busy_timeout(Duration::from_secs(5)).unwrap();
    let delayed_failure = writer
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    wait_long(|| observations.lock().unwrap()[1].was_reaped());
    assert!(
        before.elapsed() >= Duration::from_secs(29) && before.elapsed() < Duration::from_secs(35)
    );
    // The blocked durable write retains the owner; completion cannot precede it.
    assert!(control.lifecycle().has_pending_owner("alice", "installed"));
    assert_eq!(
        store
            .app_worker_status("alice", "installed")
            .unwrap()
            .unwrap()
            .phase,
        WorkerPhase::Starting
    );
    // Release the writer before waiting for completion: the owner needs it
    // to persist Failed before it can publish that it is finished.
    delayed_failure.rollback().unwrap();
    wait(|| !control.lifecycle().has_pending_owner("alice", "installed"));
    wait(|| {
        store
            .app_worker_status("alice", "installed")
            .unwrap()
            .is_some_and(|worker| worker.phase == WorkerPhase::Failed)
    });
    let failed = store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert_eq!(failed.phase, WorkerPhase::Failed);
    assert_eq!(
        failed.failure.as_deref(),
        Some("app_lifecycle_notification")
    );
    assert!(control.active_app_lease("alice", "installed").is_none());
    control.lifecycle().shutdown_blocking().unwrap();
    assert_eq!(names(&frames(&observations, 1)), ["startup", "resume"]);
    assert_eq!(observations.lock().unwrap().len(), 2);
    assert!(all_reaped(&observations));
}
#[test]
fn configuration_change_carries_effective_grants_and_skips_idempotent_writes() {
    let (_scratch, _runtime, store, control, observations) = setup(Mode::Lifecycle);
    grant(&store, "connection-1");
    wait(|| contains(&observations, 0, "configuration_change"));
    let received = frames(&observations, 0);
    assert_eq!(
        received[1]["params"]["data"],
        json!({"previous":{"connections":[]},"current":{"connections":[{"generatorId":"dev.chariox.slack","connectionId":"connection-1"}]}})
    );
    let remaining = received[1]["deadline_ms"]
        .as_u64()
        .unwrap()
        .saturating_sub(crate::session::unix_epoch_ms());
    assert!((27000..=30000).contains(&remaining));
    grant(&store, "connection-1");
    std::thread::sleep(Duration::from_millis(2200));
    assert_eq!(
        names(&frames(&observations, 0)),
        ["startup", "configuration_change"]
    );
    use crate::durable_state::app_connections::ConnectionGrantCommand;
    store
        .app_connection_grant(ConnectionGrantCommand::Revoke {
            owner: "alice".into(),
            installation: "installed".into(),
            connection_id: "connection-1".into(),
        })
        .unwrap();
    wait(|| frames(&observations, 0).len() == 3);
    assert_eq!(
        frames(&observations, 0)[2]["params"]["data"]["current"],
        json!({"connections":[]})
    );
    // Receipt of the revocation frame precedes settlement of its callback.
    // Wait for a subsequent acknowledged request on the same owner thread so
    // normal shutdown does not race cancellation of the revocation callback.
    let entry = control
        .lifecycle()
        .0
        .entries
        .lock()
        .unwrap()
        .get(&("alice".to_string(), "installed".to_string()))
        .unwrap()
        .clone();
    entry
        .control
        .notify(
            "prepare_update",
            json!({"request_id":"configuration-settled"}),
        )
        .unwrap();
    control.lifecycle().shutdown_blocking().unwrap();
    assert_eq!(
        names(&frames(&observations, 0)),
        [
            "startup",
            "configuration_change",
            "configuration_change",
            "prepare_update",
            "shutdown"
        ]
    );
}
#[test]
fn configuration_deadline_terminates_without_overlapping_lifecycle() {
    let (_scratch, _runtime, store, _control, observations) =
        setup(Mode::LifecycleHangConfiguration);
    grant(&store, "connection-1");
    wait(|| contains(&observations, 0, "configuration_change"));
    let before = Instant::now();
    wait_long(|| all_reaped(&observations));
    assert!(
        before.elapsed() >= Duration::from_secs(29) && before.elapsed() < Duration::from_secs(35)
    );
    assert_eq!(
        names(&frames(&observations, 0)),
        ["startup", "configuration_change"]
    );
}
#[test]
fn shutdown_wins_over_a_hung_callback_without_waiting_for_its_deadline() {
    let (_scratch, _runtime, store, control, observations) =
        setup(Mode::LifecycleHangConfiguration);
    grant(&store, "connection-1");
    wait(|| contains(&observations, 0, "configuration_change"));
    let before = Instant::now();
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(before.elapsed() < Duration::from_secs(3));
    assert_eq!(
        names(&frames(&observations, 0)),
        ["startup", "configuration_change"]
    );
    assert!(all_reaped(&observations));
}

#[test]
fn configuration_callback_releases_every_shared_admission_permit() {
    let (_scratch, _runtime, store, control, observations) =
        setup(Mode::LifecycleHangConfiguration);
    grant(&store, "connection-1");
    wait(|| contains(&observations, 0, "configuration_change"));
    let permits = control
        .lifecycle()
        .0
        .admission
        .clone()
        .try_acquire_many_owned(8)
        .expect("App callback must not pin shared admission");
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
    drop(permits);
}

#[test]
fn idle_request_returns_without_waiting_for_suspend_and_keeps_one_owner() {
    let (_scratch, runtime, _store, control, observations) = setup(Mode::LifecycleHangSuspend);
    let catalog = control
        .active_app_lease("alice", "installed")
        .unwrap()
        .catalog()
        .clone();
    let before = Instant::now();
    control
        .lifecycle()
        .request_idle_stop_blocking("alice", catalog.clone(), || true)
        .unwrap();
    assert!(before.elapsed() < Duration::from_secs(1));
    wait(|| contains(&observations, 0, "suspend"));
    assert_eq!(
        control
            .lifecycle()
            .request_idle_stop_blocking("alice", catalog, || true),
        Err(LifecycleError::Busy)
    );
    assert_eq!(
        control.lifecycle().start_on_demand_blocking(
            "alice",
            "installed",
            runtime.handle().clone()
        ),
        Err(LifecycleError::Busy)
    );
    control.lifecycle().shutdown_blocking().unwrap();
    assert_eq!(names(&frames(&observations, 0)), ["startup", "suspend"]);
    assert!(all_reaped(&observations));
}

#[test]
fn full_dormant_capacity_keeps_the_worker_live_without_dispatch_or_failure() {
    let (_scratch, _runtime, store, control, observations) = setup(Mode::Lifecycle);
    let catalog = control
        .active_app_lease("alice", "installed")
        .unwrap()
        .catalog()
        .clone();
    let publisher = &control.lifecycle().0.publisher;
    for index in 0..64 {
        assert!(publisher
            .reserve_dormant(
                &format!("other-{index}"),
                catalog.clone(),
                json!({"connections":[]})
            )
            .unwrap()
            .commit());
    }
    assert_eq!(
        control
            .lifecycle()
            .idle_stop_blocking("alice", catalog, || true),
        Err(LifecycleError::Busy)
    );
    assert!(control.active_app_lease("alice", "installed").is_some());
    assert!(!control.is_app_dormant("alice", "installed"));
    assert_eq!(
        store
            .app_worker_status("alice", "installed")
            .unwrap()
            .unwrap()
            .phase,
        WorkerPhase::Running
    );
    assert_eq!(names(&frames(&observations, 0)), ["startup"]);
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn completed_owner_rejects_new_requests_and_returns_non_refusal_for_queued_work() {
    let control = Control::new();
    let receipt = control.enqueue("prepare_update", json!(null)).unwrap();
    control.complete();
    assert_eq!(
        control.wait_notification(receipt),
        Err(LifecycleError::NotificationNotDispatched)
    );
    assert!(matches!(
        control.enqueue("prepare_update", json!(null)),
        Err(LifecycleError::NotificationNotDispatched)
    ));
}

#[test]
fn on_demand_caller_waits_for_a_valid_resume_longer_than_twenty_seconds() {
    let (_scratch, runtime, store, control, observations) = setup(Mode::LifecycleSlowResume);
    let catalog = control
        .active_app_lease("alice", "installed")
        .unwrap()
        .catalog()
        .clone();
    control
        .lifecycle()
        .idle_stop_blocking("alice", catalog, || true)
        .unwrap();
    let before = Instant::now();
    // This is the complete production caller path delegated by
    // KernelRuntimeState::app_lease_on_demand, including its actual wait cap.
    let lease = runtime
        .block_on(crate::runtime::app_on_demand::app_lease_on_demand(
            &control,
            &store,
            "alice",
            "installed",
        ))
        .unwrap();
    assert_eq!(lease.catalog().installation_id(), "installed");
    assert!(
        before.elapsed() >= Duration::from_secs(20) && before.elapsed() < Duration::from_secs(30)
    );
    assert_eq!(names(&frames(&observations, 1)), ["startup", "resume"]);
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn an_old_owner_exit_before_dispatch_does_not_cancel_an_approved_update() {
    use crate::durable_state::app_connections::ConnectionGrantCommand;
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    let (control, observations, id) = local_update::installed(&store, &runtime);
    control.lifecycle().stop_blocking("alice", &id).unwrap();
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::LifecycleFailConfiguration);
    control
        .lifecycle()
        .start_active_blocking("alice", &id, runtime.handle().clone())
        .unwrap();
    wait(|| control.active_app_lease("alice", &id).is_some());
    let old = control
        .lifecycle()
        .0
        .entries
        .lock()
        .unwrap()
        .get(&("alice".into(), id.clone()))
        .unwrap()
        .control
        .clone();
    let (paused, ready) = std::sync::mpsc::sync_channel(1);
    let (release, resume) = std::sync::mpsc::sync_channel(1);
    let resume = Mutex::new(resume);
    *old.completion_checkpoint.lock().unwrap() = Some(Arc::new(move || {
        let _ = paused.send(());
        let _ = resume.lock().unwrap().recv();
    }));
    store
        .app_connection_grant(ConnectionGrantCommand::Grant {
            owner: "alice".into(),
            installation: id.clone(),
            generator_id: "dev.chariox.slack".into(),
            connection_id: "end-owner".into(),
            event_owner_id: "event-owner-1".into(),
            now_ms: 1,
        })
        .unwrap();
    ready.recv_timeout(Duration::from_secs(6)).unwrap();
    assert!(observations.lock().unwrap()[1].was_reaped());
    assert!(!old.finished());
    let update = local_update::stage_update(&store, &id, "owner_gone_update", "1.1.0", 0);
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    let service = control.lifecycle().clone();
    let handle = runtime.handle().clone();
    let updating = std::thread::spawn(move || {
        service.start_first_blocking("alice", "owner_gone_update", handle)
    });
    wait(|| old.notification.lock().unwrap().is_some());
    release.send(()).unwrap();
    updating.join().unwrap().unwrap();
    wait(|| {
        control
            .active_app_lease("alice", &id)
            .is_some_and(|lease| lease.catalog().generation() == update.token.generation)
    });
    assert_eq!(
        store
            .first_app_install_status("alice", "owner_gone_update")
            .unwrap()
            .phase,
        InstallPhase::Committed
    );
    assert_eq!(
        names(&frames(&observations, 1)),
        ["startup", "configuration_change"]
    );
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn explicit_start_after_failure_waits_for_the_retiring_owner() {
    let (_scratch, runtime, store, control, observations) = setup(Mode::LifecycleFailConfiguration);
    let entry = control
        .lifecycle()
        .0
        .entries
        .lock()
        .unwrap()
        .get(&("alice".into(), "installed".into()))
        .unwrap()
        .clone();
    let old = entry.control.clone();
    let (paused, ready) = std::sync::mpsc::sync_channel(1);
    let (release, resume) = std::sync::mpsc::sync_channel(1);
    let resume = Mutex::new(resume);
    *old.completion_checkpoint.lock().unwrap() = Some(Arc::new(move || {
        let _ = paused.send(());
        let _ = resume.lock().unwrap().recv();
    }));
    grant(&store, "fail-before-restart");
    ready.recv_timeout(Duration::from_secs(6)).unwrap();
    assert_eq!(
        store
            .app_worker_status("alice", "installed")
            .unwrap()
            .unwrap()
            .phase,
        WorkerPhase::Failed
    );
    assert!(observations.lock().unwrap()[0].was_reaped());
    assert!(!old.finished());
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    let service = control.lifecycle().clone();
    let handle = runtime.handle().clone();
    let (sent, received) = std::sync::mpsc::sync_channel(1);
    let restarting = std::thread::spawn(move || {
        sent.send(service.start_active_blocking("alice", "installed", handle))
            .unwrap();
    });
    // Wait for either the buggy Existing reply or the replacement joining
    // the retained thread. Completion stays blocked until this observation.
    let until = Instant::now() + Duration::from_secs(6);
    let mut early = None;
    let mut reached = false;
    while Instant::now() < until {
        early = received.try_recv().ok();
        let joining = match entry.thread.try_lock() {
            Ok(thread) => thread.is_none(),
            Err(std::sync::TryLockError::WouldBlock) => true,
            Err(error) => panic!("{error}"),
        };
        if early.is_some() || joining {
            reached = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    release.send(()).unwrap();
    restarting.join().unwrap();
    assert!(
        reached,
        "start neither returned nor joined the retiring owner"
    );
    let disposition = early.unwrap_or_else(|| received.recv().unwrap()).unwrap();
    assert!(
        matches!(disposition, StartDisposition::Starting { .. }),
        "{disposition:?}"
    );
    wait(|| control.active_app_lease("alice", "installed").is_some());
    assert_eq!(observations.lock().unwrap().len(), 2);
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn on_demand_call_during_suspend_keeps_discovery_and_waits_for_the_outcome() {
    let (_scratch, runtime, store, control, observations) = setup(Mode::LifecycleHangSuspend);
    let catalog = control
        .active_app_lease("alice", "installed")
        .unwrap()
        .catalog()
        .clone();
    assert!(control
        .lifecycle()
        .request_idle_stop_blocking("alice", catalog, || true)
        .unwrap());
    wait(|| contains(&observations, 0, "suspend"));
    assert!(control.active_app_lease("alice", "installed").is_none());
    assert!(control.is_app_dormant("alice", "installed"));
    assert_eq!(control.dormant_app_catalogs("alice").len(), 1);
    assert!(control.dormant_app_keys().is_empty());
    assert!(control
        .lifecycle()
        .0
        .publisher
        .dormant_configuration("alice", "installed")
        .is_none());
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand(
            &control,
            &store,
            "alice",
            "installed",
        );
        tokio::pin!(lease);
        assert!(
            tokio::time::timeout(Duration::from_millis(400), &mut lease)
                .await
                .is_err(),
            "the call must wait for the retained suspension owner"
        );
        let lifecycle = control.lifecycle().clone();
        tokio::task::spawn_blocking(move || lifecycle.shutdown_blocking())
            .await
            .unwrap()
            .unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(2), lease)
            .await
            .unwrap()
            .is_err());
    });
    assert!(!control.is_app_dormant("alice", "installed"));
    assert!(control.dormant_app_catalogs("alice").is_empty());
    assert_eq!(names(&frames(&observations, 0)), ["startup", "suspend"]);
    assert!(all_reaped(&observations));
}

#[test]
fn on_demand_full_live_limit_without_an_evictable_victim_fails_promptly() {
    let (_scratch, runtime, store, control, observations) = setup(Mode::Lifecycle);
    let catalog = control
        .active_app_lease("alice", "installed")
        .unwrap()
        .catalog()
        .clone();
    control
        .lifecycle()
        .idle_stop_blocking("alice", catalog, || true)
        .unwrap();
    // Under real memory pressure with a non-evictable retained entry holding
    // the only slot, on-demand start fails promptly without hanging.
    let _pressure = crate::runtime::app_memory_pressure::TestMemoryPressureGuard::set(true);
    {
        let mut entries = control.lifecycle().0.entries.lock().unwrap();
        entries.insert(
            ("alice".into(), "in-front".into()),
            Arc::new(Entry {
                attempt: "in-front".into(),
                control: Arc::new(Control::new()),
                thread: Mutex::new(None),
            }),
        );
    }
    let before = Instant::now();
    runtime.block_on(async {
        assert!(tokio::time::timeout(
            Duration::from_secs(2),
            crate::runtime::app_on_demand::app_lease_on_demand(
                &control,
                &store,
                "alice",
                "installed",
            ),
        )
        .await
        .unwrap()
        .is_err());
    });
    assert!(before.elapsed() < Duration::from_secs(2));
    assert!(control.is_app_dormant("alice", "installed"));
    assert_eq!(observations.lock().unwrap().len(), 1);
    control
        .lifecycle()
        .0
        .entries
        .lock()
        .unwrap()
        .remove(&("alice".into(), "in-front".into()));
    drop(_pressure);
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn an_idle_app_stays_discoverable_and_starts_on_demand_after_enrollment() {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let (control, observations) = make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    control.seed_dormant("alice", "installed");
    assert!(control.is_app_dormant("alice", "installed"));

    store
        .enroll_owner(crate::durable_state::owner_enrollment::OwnerEnrollment::new("alice", "bob"))
        .unwrap();
    control.enroll_owner("alice", "bob").unwrap();

    assert!(control.is_app_dormant("bob", "installed"));
    assert!(!control.is_app_dormant("alice", "installed"));
    let discovered = store
        .current_app_catalogs("bob", &control.dormant_app_catalogs("bob"))
        .unwrap();
    assert_eq!(
        discovered.len(),
        1,
        "the idle App's tools stay listed for the enrolled owner"
    );
    control
        .lifecycle()
        .start_on_demand_blocking("bob", "installed", runtime.handle().clone())
        .unwrap();
    wait(|| control.active_app_lease("bob", "installed").is_some());
    control
        .lifecycle()
        .stop_blocking("bob", "installed")
        .unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn install_job_busy_cannot_abort_handoff_while_recovery_is_paused_in_prepare_update() {
    use crate::local::{ClientAppViewRequest, ClientAppViewResponse};
    use crate::runtime::client_app_view_handoff::{
        AdmissionDecision, MutationAdmissionRequest, OpenGate, OperationKey,
        REASON_APP_UPDATE_PREPARING,
    };
    use std::sync::mpsc;

    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    let (control, observations, id) = local_update::installed(&store, &runtime);
    control.lifecycle().stop_blocking("alice", &id).unwrap();
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    control
        .lifecycle()
        .start_active_blocking("alice", &id, runtime.handle().clone())
        .unwrap();
    wait(|| control.active_app_lease("alice", &id).is_some());

    let req = "handoff_ownership_race";
    let update = local_update::stage_update(&store, &id, req, "1.1.0", 0);

    // Pause the install job right after it arms the quiescent handoff barrier
    // (`joined_existing == false`) and before it calls `start_first_blocking`.
    let (armed_tx, armed_rx) = mpsc::channel();
    let (resume_job_tx, resume_job_rx) = mpsc::channel();
    let resume_job_rx = Arc::new(Mutex::new(resume_job_rx));
    control
        .installs()
        .fixture_after_handoff_checkpoint(Some(Arc::new(move || {
            let _ = armed_tx.send(());
            let _ = resume_job_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(15));
        })));

    let control_for_job = control.clone();
    let job_task = runtime.spawn(async move {
        control_for_job
            .installs()
            .run_start_job_for_test("alice", req)
            .await
    });
    armed_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("install job must arm PreparingUpdate barrier");
    control.installs().fixture_after_handoff_checkpoint(None);

    // Hold a real ClientAppView::Open on that armed barrier.
    let handoff = control.client_views().handoff();
    let mut held_rx = handoff.subscribe_held_open_waiters("alice", &id);
    let control_for_open = control.clone();
    let id_for_open = id.clone();
    let open_task = runtime.spawn(async move {
        control_for_open
            .client_view_request(
                "alice",
                ClientAppViewRequest::Open {
                    installation_id: id_for_open,
                },
            )
            .await
    });
    runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(5),
            held_rx.wait_for(|count| *count >= 1),
        )
        .await
        .expect("Open must reach held barrier")
        .expect("held waiter watch open");
    });

    // Now recovery enters `start_first_blocking` for the same request, takes the
    // per-installation start guard, claims ownership of the handoff, and pauses
    // right at old-worker `prepare_update`.
    let (entered_prepare_tx, entered_prepare_rx) = mpsc::channel();
    let (release_prepare_tx, release_prepare_rx) = mpsc::channel();
    let release_prepare_rx = Arc::new(Mutex::new(release_prepare_rx));
    *control
        .lifecycle()
        .0
        .prepare_update_checkpoint
        .lock()
        .unwrap() = Some(Arc::new(move || {
        let _ = entered_prepare_tx.send(());
        let _ = release_prepare_rx
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(15));
    }));

    let lifecycle_for_recovery = control.lifecycle().clone();
    let handle_for_recovery = runtime.handle().clone();
    let recovery_thread = std::thread::spawn(move || {
        lifecycle_for_recovery.start_first_blocking("alice", req, handle_for_recovery)
    });
    entered_prepare_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("recovery must pause inside prepare_update");

    // Resume the install job: its `start_first_blocking` hits Busy because recovery
    // holds the start guard. It must NOT abort the handoff barrier recovery owns.
    resume_job_tx.send(()).unwrap();
    let job_outcome = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), job_task)
            .await
            .expect("install job must finish promptly on Busy")
            .expect("install job task join")
    });
    assert_eq!(job_outcome, Err("busy"));

    // While recovery is still paused in prepare_update, the barrier must stay armed,
    // held Open must stay held, and unseen gen-1 mutations must stay refused.
    assert!(
        !open_task.is_finished(),
        "competing Busy install job must not wake held Open while recovery owns the handoff"
    );
    assert!(matches!(
        handoff.check_open_admission("alice", &id).unwrap(),
        OpenGate::Held { .. }
    ));
    let refused = handoff
        .admit_mutation(
            &MutationAdmissionRequest {
                key: OperationKey {
                    owner_id: "alice".into(),
                    scope_id: "scope-1".into(),
                    installation_id: id.clone(),
                    generation: 1,
                    operation_id: "op-during-recovery-prepare".into(),
                },
                view_id: "view-1".into(),
                method: "write".into(),
                input_digest: "digest-1".into(),
                prepare_save: false,
                expected_state_revision: None,
                draft_ref: None,
            },
            2_000,
        )
        .unwrap();
    assert!(matches!(
        refused,
        AdmissionDecision::RefusedNotAdmitted { ref reason, .. }
            if reason == REASON_APP_UPDATE_PREPARING
    ));

    // Release recovery from prepare_update; it drains the old worker, commits gen 2,
    // and wakes the held Open on generation 2.
    *control
        .lifecycle()
        .0
        .prepare_update_checkpoint
        .lock()
        .unwrap() = None;
    release_prepare_tx.send(()).unwrap();
    assert!(recovery_thread.join().unwrap().is_ok());

    let opened = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(15), open_task)
            .await
            .expect("held Open must wake once recovery commits generation 2")
            .expect("open task join")
    });
    // `local_update::stage_update` uses a Node fixture package, so `open_verified`
    // returns `InvalidRequest` once `open_or_held` wakes on committed generation 2;
    // the coordinator's active generation and gen-1 fence confirm the swap committed.
    match opened {
        Ok(ClientAppViewResponse::Opened(desc)) => {
            assert_eq!(desc.generation, update.token.generation.to_string());
        }
        Err(crate::local::AppRequestErrorCode::InvalidRequest) => {}
        other => panic!("unexpected held Open outcome after generation 2 commit: {other:?}"),
    }
    assert!(matches!(
        handoff.check_open_admission("alice", &id).unwrap(),
        OpenGate::Allowed { generation } if generation == update.token.generation
    ));
    assert!(handoff.is_generation_fenced("alice", &id, 1).unwrap());
    assert_eq!(
        store.get_app_installation("alice", &id).unwrap().generation,
        update.token.generation
    );
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn fenced_writer_after_unknown_commit_wakes_held_open_with_storage_error() {
    use crate::local::{AppRequestErrorCode, ClientAppViewRequest};

    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    let (control, observations, id) = local_update::installed(&store, &runtime);
    control.lifecycle().stop_blocking("alice", &id).unwrap();
    {
        let mut fixture = control.lifecycle().0.fixture.lock().unwrap();
        let platform = fixture.as_mut().unwrap();
        platform.lifecycle = Some(Mode::Lifecycle);
        platform.fail_commit_unknown = false;
    }
    control
        .lifecycle()
        .start_active_blocking("alice", &id, runtime.handle().clone())
        .unwrap();
    wait(|| control.active_app_lease("alice", &id).is_some());

    let req = "unknown_commit_fence";
    let update = local_update::stage_update(&store, &id, req, "1.1.0", 0);
    let handoff = control.client_views().handoff();
    handoff.register_installation("alice", &id, 1).unwrap();
    let (_notice, joined) = handoff
        .begin_prepare_update_for_request(
            "alice",
            &id,
            update.token.generation,
            Some(req),
            1_000,
            None,
        )
        .unwrap();
    assert!(!joined);

    // Hold a real ClientAppView::Open before the unknown-commit failure happens.
    let mut held_rx = handoff.subscribe_held_open_waiters("alice", &id);
    let control_for_open = control.clone();
    let id_for_open = id.clone();
    let open_task = runtime.spawn(async move {
        control_for_open
            .client_view_request(
                "alice",
                ClientAppViewRequest::Open {
                    installation_id: id_for_open,
                },
            )
            .await
    });
    runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(5),
            held_rx.wait_for(|count| *count >= 1),
        )
        .await
        .expect("Open must reach held barrier before CommitUnknown")
        .expect("held waiter watch open");
    });

    // Inject CommitUnknown at first_install::activate so owner::run executes the real
    // fenced-writer exit path.
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .fail_commit_unknown = true;
    control
        .lifecycle()
        .start_first_blocking("alice", req, runtime.handle().clone())
        .unwrap();

    let held_result = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(15), open_task)
            .await
            .expect("held Open must wake promptly when writer is fenced")
            .expect("open task join")
    });
    assert_eq!(
        held_result,
        Err(AppRequestErrorCode::StorageUnavailable),
        "fenced writer must return StorageUnavailable to held Open instead of hanging"
    );
    assert!(
        store.require_writer_healthy().is_err(),
        "durable writer must remain fenced after indeterminate commit"
    );

    // Subsequent Open admission must stay fenced with StorageUnavailable (never reopen gen 1).
    let followup = runtime.block_on(control.client_view_request(
        "alice",
        ClientAppViewRequest::Open {
            installation_id: id.clone(),
        },
    ));
    assert_eq!(
        followup,
        Err(AppRequestErrorCode::StorageUnavailable),
        "generation admission must stay fenced after CommitUnknown"
    );

    let _ = control.lifecycle().shutdown_blocking();
    assert!(all_reaped(&observations));
}

#[test]
fn row_1286_unlimited_apps_without_pressure_and_strict_order_under_memory_pressure() {
    use crate::runtime::app_memory_pressure::TestMemoryPressureGuard;
    use crate::runtime::app_views::AppViewBinding;

    let _no_pressure = TestMemoryPressureGuard::set(false);
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let apps = ["app-1", "app-2", "app-3", "app-4", "app-5", "app-6"];
    for id in apps {
        crate::durable_state::app_state::fixture_installation(&store, "alice", id);
    }
    let (control, observations) = make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    for id in apps {
        control.seed_dormant("alice", id);
    }

    let open_user_view = |id: &str| {
        control
            .user_views()
            .open(
                "alice",
                AppViewBinding {
                    owner: "alice".into(),
                    installation: id.into(),
                    generation: 1,
                    panel: Default::default(),
                    logical_tab: None,
                },
                id,
            )
            .unwrap()
    };

    // 1) No fixed 4-App cap: rapidly opening all 6 Apps keeps ALL 6 running simultaneously.
    // Open visible windows on app-1 (oldest), app-2 (Room Tab view — proves kernel-wide
    // visibility across attached clients!), and app-3 (in front). Leave app-4, app-5, app-6
    // hidden with MORE RECENT use than app-1..app-3!
    let _v1 = open_user_view("app-1");
    control.views().register(
        "room-1",
        "tab-app-2",
        AppViewBinding {
            owner: "alice".into(),
            installation: "app-2".into(),
            generation: 1,
            panel: Default::default(),
            logical_tab: None,
        },
    );
    let _v3 = open_user_view("app-3");
    runtime.block_on(async {
        for id in apps {
            let lease =
                crate::runtime::app_on_demand::app_lease_on_demand(&control, &store, "alice", id)
                    .await
                    .unwrap_or_else(|e| panic!("{id} must start without any fixed App cap: {e}"));
            lease.touch();
        }
    });
    for id in apps {
        assert!(
            control.active_app_lease("alice", id).is_some(),
            "all 6 Apps must run simultaneously when not under memory pressure ({id})"
        );
    }

    // 2) Under real memory pressure, pause order is strictly:
    //    Tier 1: hidden Apps (no visible window on ANY client), LRU first — EVEN THOUGH
    //            app-4/app-5/app-6 were used MORE recently than visible app-1/app-2/app-3!
    //    Tier 2: only after NO hidden Apps remain, older visible Apps (app-1, then app-2);
    //    Tier 3: the App in front (app-3) is NEVER paused.
    let _pressure = TestMemoryPressureGuard::set(true);
    for expected in ["app-4", "app-5", "app-6", "app-1", "app-2"] {
        let evicted = runtime.block_on(crate::runtime::app_on_demand::evict_idle_app(
            &control, &store, "", "",
        ));
        assert!(evicted, "memory pressure must pause {expected}");
        // An App counts as dormant from the moment its pause is reserved, while it is still listed
        // as running: the next pause is asked for only once it has left that list.
        wait(|| {
            control.is_app_dormant("alice", expected)
                && control.active_app_lease("alice", expected).is_none()
        });
        assert!(
            control.active_app_lease("alice", "app-3").is_some(),
            "the App in front (app-3) must NEVER be paused while pausing {expected}"
        );
    }
    // Only the App in front (app-3) remains live: further memory pressure NEVER pauses it!
    let evicted_front = runtime.block_on(crate::runtime::app_on_demand::evict_idle_app(
        &control, &store, "", "",
    ));
    assert!(
        !evicted_front,
        "the App in front (app-3) must NEVER be paused"
    );
    assert!(control.active_app_lease("alice", "app-3").is_some());

    // 3) Once memory pressure clears, reopening paused app-1 resumes automatically with no prompt.
    drop(_pressure);
    runtime.block_on(async {
        let lease =
            crate::runtime::app_on_demand::app_lease_on_demand(&control, &store, "alice", "app-1")
                .await
                .expect("paused app-1 must automatically resume when reopened");
        lease.touch();
    });
    assert!(control.active_app_lease("alice", "app-1").is_some());
    assert!(control.active_app_lease("alice", "app-3").is_some());

    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn row_2225_opening_a_new_visible_app_under_memory_pressure_pauses_previous_foreground_app() {
    use crate::runtime::app_memory_pressure::TestMemoryPressureGuard;
    use crate::runtime::app_views::AppViewBinding;
    let _no_pressure = TestMemoryPressureGuard::set(false);
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    for id in ["mail", "calendar"] {
        crate::durable_state::app_state::fixture_installation(&store, "alice", id);
    }
    let (control, observations) = make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    for id in ["mail", "calendar"] {
        control.seed_dormant("alice", id);
    }
    let open_user_view = |id: &str| {
        control
            .user_views()
            .open(
                "alice",
                AppViewBinding {
                    owner: "alice".into(),
                    installation: id.into(),
                    generation: 1,
                    panel: Default::default(),
                    logical_tab: None,
                },
                id,
            )
            .unwrap()
    };

    // Start Mail with a visible view and Calendar dormant (no active worker).
    let _mail_view = open_user_view("mail");
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            &control, &store, "alice", "mail",
        )
        .await
        .expect("mail starts");
        lease.touch();
    });
    assert!(control.active_app_lease("alice", "mail").is_some());

    // Under real memory pressure, opening visible Calendar supersedes Mail as the foreground App:
    // Mail pauses cleanly to Dormant and Calendar starts immediately.
    let _pressure = TestMemoryPressureGuard::set(true);
    let _cal_view = open_user_view("calendar");
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            &control, &store, "alice", "calendar",
        )
        .await
        .expect("opening Calendar under memory pressure must pause Mail and start Calendar");
        lease.touch();
    });
    assert!(control.active_app_lease("alice", "calendar").is_some());
    wait(|| {
        control.is_app_dormant("alice", "mail")
            && control.active_app_lease("alice", "mail").is_none()
    });

    // Switching back to Mail while memory is still tight pauses Calendar and resumes Mail.
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            &control, &store, "alice", "mail",
        )
        .await
        .expect("reopening Mail under memory pressure must pause Calendar and resume Mail");
        lease.touch();
    });
    assert!(control.active_app_lease("alice", "mail").is_some());
    wait(|| {
        control.is_app_dormant("alice", "calendar")
            && control.active_app_lease("alice", "calendar").is_none()
    });

    drop(_pressure);
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn row_2412_a_quarantined_installed_app_keeps_the_app_update_advice_on_a_cached_wake() {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let control = AppControlService::new(store.clone());
    // A background caller already has the catalog when a competing start
    // records the contract refusal. Its next check is the durable start gate.
    control.seed_dormant("alice", "installed");
    assert!(control.is_app_dormant("alice", "installed"));
    let budget = || AppOperationBudget::from_supervisor(|| false);
    let admission = store
        .claim_active_app_start("alice", "installed", "old-contract", false, budget())
        .unwrap();
    let failure = LifecycleError::IncompatibleContract.to_string();
    for _ in 0..4 {
        store
            .record_app_worker(
                &admission,
                WorkerPhase::Failed,
                true,
                Some(&failure),
                budget(),
            )
            .unwrap();
    }
    let error = runtime
        .block_on(crate::runtime::app_on_demand::app_lease_on_demand(
            &control,
            &store,
            "alice",
            "installed",
        ))
        .err()
        .expect("a quarantined App must not start");
    let crate::error::DaemonError::RelayTransport {
        code,
        message,
        retryable,
        ..
    } = error
    else {
        panic!("expected an App update refusal, got {error}");
    };
    assert_eq!(code, "app_update_required");
    assert!(!retryable);
    assert!(message.contains("This App needs an update"));
    assert!(message.contains("Update it from the Store"));
    assert!(!message.contains("Update Chariox"));
}

#[test]
fn row_2310_person_open_restarts_failed_or_quarantined_app_and_reports_specific_failure() {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let native = Arc::new(NativeFixture::compile().unwrap());
    let (control, observations) = make_control(&store, native);

    // Record 4 consecutive failures (`app_worker_exited`) so the App is both Failed and Quarantined.
    let admission = store
        .claim_active_app_start(
            "alice",
            "installed",
            "crashed-attempt",
            false,
            crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
        )
        .unwrap();
    for _ in 0..4 {
        store
            .record_app_worker(
                &admission,
                WorkerPhase::Failed,
                true,
                Some("app_worker_exited"),
                crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
            )
            .unwrap();
    }
    let failed = store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert_eq!(failed.phase, WorkerPhase::Failed);
    assert!(failed.is_quarantined());

    // Background/agent on-demand call respects quarantine AND explains why it failed.
    let bg_err = runtime
        .block_on(crate::runtime::app_on_demand::app_lease_on_demand(
            &control,
            &store,
            "alice",
            "installed",
        ))
        .err()
        .expect("quarantined background call must fail");
    assert!(
        bg_err.to_string().contains("exited unexpectedly"),
        "expected specific failure reason, got: {bg_err}"
    );

    // Pressing/opening the App as the person clears the failure/quarantine and starts it immediately.
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            &control,
            &store,
            "alice",
            "installed",
        )
        .await
        .expect("person opening a failed/quarantined App must start it again");
        lease.touch();
    });
    let running = store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert_eq!(running.phase, WorkerPhase::Running);
    assert_eq!(running.failures, 0);
    assert_eq!(running.failure, None);

    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn row_2225_background_view_changes_poll_under_memory_pressure_never_pauses_foreground_app() {
    use crate::runtime::app_memory_pressure::TestMemoryPressureGuard;
    use crate::runtime::app_views::AppViewBinding;
    let _no_pressure = TestMemoryPressureGuard::set(false);
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    for id in ["mail", "calendar"] {
        crate::durable_state::app_state::fixture_installation(&store, "alice", id);
    }
    let (control, observations) = make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    for id in ["mail", "calendar"] {
        control.seed_dormant("alice", id);
    }
    let open_user_view = |id: &str| {
        control
            .user_views()
            .open(
                "alice",
                AppViewBinding {
                    owner: "alice".into(),
                    installation: id.into(),
                    generation: 1,
                    panel: Default::default(),
                    logical_tab: None,
                },
                id,
            )
            .unwrap()
    };

    // Both Mail and Calendar have open visible windows on the desk.
    let _mail_view = open_user_view("mail");
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            &control, &store, "alice", "mail",
        )
        .await
        .expect("mail starts");
        lease.touch();
    });

    // Under real memory pressure, the person opens Calendar -> Mail pauses to Dormant.
    let _pressure = TestMemoryPressureGuard::set(true);
    let _cal_view = open_user_view("calendar");
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            &control, &store, "alice", "calendar",
        )
        .await
        .expect("calendar starts by pausing mail");
        lease.touch();
    });
    wait(|| {
        control.is_app_dormant("alice", "mail")
            && control.active_app_lease("alice", "mail").is_none()
    });
    assert!(control.active_app_lease("alice", "calendar").is_some());

    // Mail's open window sends a background `view_changes` poll (ordinary on-demand path)
    // and a background wake calls `evict_idle_app("alice", "mail")`:
    // neither may pause Calendar (the App in front).
    let evicted = runtime.block_on(crate::runtime::app_on_demand::evict_idle_app(
        &control, &store, "alice", "mail",
    ));
    assert!(
        !evicted,
        "background eviction for a paused visible App must never pause the App in front"
    );
    let poll_err = runtime
        .block_on(crate::runtime::app_on_demand::app_lease_on_demand(
            &control, &store, "alice", "mail",
        ))
        .err()
        .expect("background view_changes poll must not evict foreground Calendar under pressure");
    assert!(
        poll_err.to_string().contains("memory"),
        "expected memory pressure reason, got: {poll_err}"
    );
    assert!(
        control.active_app_lease("alice", "calendar").is_some(),
        "foreground Calendar must remain running"
    );
    assert!(
        control.is_app_dormant("alice", "mail"),
        "paused Mail must remain dormant"
    );

    drop(_pressure);
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn row_2310_background_view_changes_polls_on_crashing_app_reach_quarantine_and_return_reason() {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let (control, observations) = make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
    // Make every start fail immediately on registration, simulating a crashing App.
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::WrongHandlers);
    control.seed_dormant("alice", "installed");

    for attempt_num in 1..=4_u32 {
        let err = runtime
            .block_on(crate::runtime::app_on_demand::app_lease_on_demand(
                &control,
                &store,
                "alice",
                "installed",
            ))
            .err()
            .expect("crashing App start must fail");
        assert!(
            !err.to_string().contains("The App is not running"),
            "must surface specific failure reason on attempt {attempt_num}, got: {err}"
        );
        let status = store
            .app_worker_status("alice", "installed")
            .unwrap()
            .unwrap();
        assert_eq!(status.phase, WorkerPhase::Failed);
        assert_eq!(status.failures, attempt_num);
        if attempt_num < 4 {
            // Advance past backoff so the next background poll attempts another restart.
            rusqlite::Connection::open(scratch.0.join("kernel.sqlite"))
                .unwrap()
                .execute(
                    "UPDATE app_worker_lifecycle SET updated_ms=updated_ms-60000 WHERE installation_id='installed'",
                    [],
                )
                .unwrap();
        }
    }

    let quarantined = store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert!(quarantined.is_quarantined());
    let spawns_at_quarantine = observations.lock().unwrap().len();

    // Even after waiting past backoff, a 5th background poll is refused at quarantine
    // without spawning another worker and still returns the specific failure reason.
    rusqlite::Connection::open(scratch.0.join("kernel.sqlite"))
        .unwrap()
        .execute(
            "UPDATE app_worker_lifecycle SET updated_ms=updated_ms-60000 WHERE installation_id='installed'",
            [],
        )
        .unwrap();
    let err = runtime
        .block_on(crate::runtime::app_on_demand::app_lease_on_demand(
            &control,
            &store,
            "alice",
            "installed",
        ))
        .err()
        .expect("quarantined App must refuse background poll");
    assert!(!err.to_string().contains("The App is not running"));
    assert_eq!(
        observations.lock().unwrap().len(),
        spawns_at_quarantine,
        "quarantined background poll must not spawn another worker"
    );

    // Once healthy, an explicit person open/press clears quarantine and starts cleanly.
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            &control,
            &store,
            "alice",
            "installed",
        )
        .await
        .expect("explicit person press clears quarantine");
        lease.touch();
    });
    let recovered = store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert_eq!(recovered.phase, WorkerPhase::Running);
    assert_eq!(recovered.failures, 0);

    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn row_2225_paused_camera_frame_call_under_memory_pressure_leaves_foreground_app_running() {
    use crate::runtime::app_memory_pressure::TestMemoryPressureGuard;
    use crate::runtime::app_views::AppViewBinding;
    use crate::runtime::state::app_view_runtime::{is_explicit_person_view_call, ViewCaller};

    let _no_pressure = TestMemoryPressureGuard::set(false);
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    for id in ["camera", "calendar"] {
        crate::durable_state::app_state::fixture_installation(&store, "alice", id);
    }
    let (control, observations) = make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
    control
        .lifecycle()
        .0
        .fixture
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .lifecycle = Some(Mode::Lifecycle);
    for id in ["camera", "calendar"] {
        control.seed_dormant("alice", id);
    }
    let open_user_view = |id: &str| {
        control
            .user_views()
            .open(
                "alice",
                AppViewBinding {
                    owner: "alice".into(),
                    installation: id.into(),
                    generation: 1,
                    panel: Default::default(),
                    logical_tab: None,
                },
                id,
            )
            .unwrap()
    };

    // Camera starts visible first; then under memory pressure the person opens Calendar,
    // which pauses Camera to Dormant while Camera's window remains open.
    let _camera_view = open_user_view("camera");
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            &control, &store, "alice", "camera",
        )
        .await
        .expect("camera starts");
        lease.touch();
    });

    let _pressure = TestMemoryPressureGuard::set(true);
    let _cal_view = open_user_view("calendar");
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            &control, &store, "alice", "calendar",
        )
        .await
        .expect("calendar starts by pausing camera");
        lease.touch();
    });
    wait(|| {
        control.is_app_dormant("alice", "camera")
            && control.active_app_lease("alice", "camera").is_none()
    });
    let cal_lease = control
        .active_app_lease("alice", "calendar")
        .expect("calendar must be running");

    // Quiet reservation (used for background polls on live Apps) must not advance foreground recency,
    // whereas an explicit press reservation does.
    let seq_before = cal_lease.last_used_seq();
    let quiet_slot = cal_lease
        .reserve_call_quiet(Duration::from_secs(5))
        .expect("quiet reserve");
    drop(quiet_slot);
    assert_eq!(
        cal_lease.last_used_seq(),
        seq_before,
        "background poll reserve_call_quiet must not advance last_used_seq"
    );
    let loud_slot = cal_lease
        .reserve_call(Duration::from_secs(5))
        .expect("explicit reserve");
    drop(loud_slot);
    assert!(
        cal_lease.last_used_seq() > seq_before,
        "explicit reserve_call must advance last_used_seq"
    );
    drop(cal_lease);

    // Paused Camera's automatic loop methods (`camera_preview_frame`, `camera_status`,
    // `camera_viewfinder_stop`) must take the ordinary on-demand path, be refused under
    // memory pressure, and leave foreground Calendar running.
    let owner = ViewCaller::Owner(None);
    for method in [
        "camera_preview_frame",
        "camera_status",
        "camera_viewfinder_stop",
    ] {
        assert!(
            !is_explicit_person_view_call(&owner, method),
            "{method} must not count as an explicit press"
        );
        let err = runtime
            .block_on(crate::runtime::app_on_demand::app_lease_on_demand(
                &control, &store, "alice", "camera",
            ))
            .err()
            .expect("paused Camera loop call under pressure must not pause foreground Calendar");
        assert!(
            err.to_string().contains("memory"),
            "expected memory pressure message for {method}, got: {err}"
        );
        assert!(
            control.active_app_lease("alice", "calendar").is_some(),
            "Calendar must remain running after Camera's {method}"
        );
        assert!(
            control.is_app_dormant("alice", "camera"),
            "Camera must remain dormant after {method}"
        );
    }

    // An explicit person press in Camera (e.g. restarting viewfinder or pressing shutter)
    // DOES supersede Calendar and resume Camera.
    assert!(is_explicit_person_view_call(
        &owner,
        "camera_viewfinder_start"
    ));
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            &control, &store, "alice", "camera",
        )
        .await
        .expect("explicit Camera press must resume Camera and pause Calendar");
        lease.touch();
    });
    assert!(control.active_app_lease("alice", "camera").is_some());
    wait(|| {
        control.is_app_dormant("alice", "calendar")
            && control.active_app_lease("alice", "calendar").is_none()
    });

    drop(_pressure);
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

#[test]
fn row_2310_person_open_restarts_dormant_app_whose_background_wake_crashed_during_backoff() {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let (control, observations) = make_control(&store, Arc::new(NativeFixture::compile().unwrap()));

    // Simulate a dormant App whose dormant catalog is still cached when a background wake
    // tried to start it and crashed (leaving Failed with failures=1 inside the 1s backoff window).
    control.seed_dormant("alice", "installed");
    let admission = store
        .claim_active_app_start(
            "alice",
            "installed",
            "wake-crashed-attempt",
            false,
            crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
        )
        .unwrap();
    store
        .record_app_worker(
            &admission,
            WorkerPhase::Failed,
            true,
            Some("app_worker_exited"),
            crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
        )
        .unwrap();
    assert!(control.is_app_dormant("alice", "installed"));

    // Background caller still respects restart backoff.
    let bg_err = runtime
        .block_on(crate::runtime::app_on_demand::app_lease_on_demand(
            &control,
            &store,
            "alice",
            "installed",
        ))
        .err()
        .expect("background call during backoff must be deferred");
    assert!(
        bg_err.to_string().contains("waiting a moment")
            || bg_err.to_string().contains("exited unexpectedly"),
        "expected specific failure/backoff message, got: {bg_err}"
    );

    // Explicit person open/press bypasses backoff even while the dormant catalog is still cached.
    runtime.block_on(async {
        let lease = crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            &control,
            &store,
            "alice",
            "installed",
        )
        .await
        .expect("explicit person open must restart dormant+failed App immediately during backoff");
        lease.touch();
    });
    let running = store
        .app_worker_status("alice", "installed")
        .unwrap()
        .unwrap();
    assert_eq!(running.phase, WorkerPhase::Running);
    assert_eq!(running.failures, 0);

    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

/// Row 2978: Chariox refused the App as too new and was updated since. An agent's next call
/// starts the App; the old refusal must not keep answering until the person opens it.
#[test]
fn row_2978_an_updated_chariox_forgets_that_the_app_was_too_new() {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let control = AppControlService::new(store.clone());
    let budget = || AppOperationBudget::from_supervisor(|| false);
    let admission = store
        .claim_active_app_start("alice", "installed", "too-new", false, budget())
        .unwrap();
    let failure = LifecycleError::NeedsNewerChariox.to_string();
    for _ in 0..4 {
        store
            .record_app_worker(
                &admission,
                WorkerPhase::Failed,
                true,
                Some(&failure),
                budget(),
            )
            .unwrap();
    }
    let error = runtime
        .block_on(crate::runtime::app_on_demand::app_lease_on_demand(
            &control,
            &store,
            "alice",
            "installed",
        ))
        .err()
        .expect("this fixture has no runner, so the new start ends in its own error");
    assert!(
        !error.to_string().contains(&failure),
        "the release fits now, yet the old refusal answered: {error}"
    );
}

/// Row 2978: an older Chariox stored a newer App as "contract does not fit". After its update the
/// person's press and an agent's call start the App instead of hearing that the App needs an update.
#[test]
fn row_2978_an_app_an_older_chariox_refused_by_contract_starts_after_its_update() {
    for (person, dormant) in [(true, false), (true, true), (false, false)] {
        let scratch = Scratch::new();
        let runtime = runtime();
        let store = scratch.store();
        fixture_event_catalog(&store);
        stage(&store);
        let (control, observations) =
            make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
        let budget = || AppOperationBudget::from_supervisor(|| false);
        let admission = store
            .claim_active_app_start("alice", "installed", "older-chariox", false, budget())
            .unwrap();
        for _ in 0..4 {
            store
                .record_app_worker(
                    &admission,
                    WorkerPhase::Failed,
                    true,
                    Some(&LifecycleError::IncompatibleContract.to_string()),
                    budget(),
                )
                .unwrap();
        }
        if dormant {
            control.seed_dormant("alice", "installed");
        }
        let lease = runtime.block_on(async {
            use crate::runtime::app_on_demand::{
                app_lease_on_demand, app_lease_on_demand_for_person,
            };
            if person {
                app_lease_on_demand_for_person(&control, &store, "alice", "installed").await
            } else {
                app_lease_on_demand(&control, &store, "alice", "installed").await
            }
        });
        assert!(
            lease.is_ok(),
            "the App fits this Chariox (person {person}, dormant {dormant}): {}",
            lease.err().unwrap()
        );
        drop(lease);
        control.lifecycle().shutdown_blocking().unwrap();
        assert!(all_reaped(&observations));
    }
}

/// Row 2978: a dormant App that was too new starts at an agent's call once Chariox was updated.
#[test]
fn row_2978_an_updated_chariox_starts_a_dormant_app_it_refused_as_too_new() {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let (control, observations) = make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
    let budget = || AppOperationBudget::from_supervisor(|| false);
    let admission = store
        .claim_active_app_start("alice", "installed", "too-new", false, budget())
        .unwrap();
    for _ in 0..4 {
        store
            .record_app_worker(
                &admission,
                WorkerPhase::Failed,
                true,
                Some(&LifecycleError::NeedsNewerChariox.to_string()),
                budget(),
            )
            .unwrap();
    }
    control.seed_dormant("alice", "installed");
    let lease = runtime.block_on(crate::runtime::app_on_demand::app_lease_on_demand(
        &control,
        &store,
        "alice",
        "installed",
    ));
    assert!(lease.is_ok(), "{}", lease.err().unwrap());
    drop(lease);
    control.lifecycle().shutdown_blocking().unwrap();
    assert!(all_reaped(&observations));
}

/// Row 2978: a start that an update or a stuck notification interrupts is stored as stopped
/// although the App may run. The call starts it once more instead of waiting three minutes.
#[test]
fn row_2978_an_interrupted_start_is_tried_once_more_at_once() {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let (control, _observations) =
        make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
    control.seed_dormant("alice", "installed");
    let inner = control.lifecycle().0.clone();
    let once = std::sync::Once::new();
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = starts.clone();
    *control.lifecycle().0.start_checkpoint.lock().unwrap() = Some(Arc::new(move |at| {
        if at == StartCheckpoint::BeforePublication {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            once.call_once(|| {
                let key = ("alice".to_owned(), "installed".to_owned());
                inner.entries.lock().unwrap()[&key].control.cancel(false);
            });
        }
    }));
    let lease = runtime
        .block_on(async {
            tokio::time::timeout(
                Duration::from_secs(20),
                crate::runtime::app_on_demand::app_lease_on_demand(
                    &control,
                    &store,
                    "alice",
                    "installed",
                ),
            )
            .await
        })
        .expect("the call must not wait for a start that is over");
    assert!(lease.is_ok(), "{:?}", lease.err());
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 2);
    drop(lease);
    control.lifecycle().shutdown_blocking().unwrap();
}

/// Row 2978: a start that ends before it stored anything still has a reason. The call says it at
/// once instead of waiting three minutes and blaming a slow machine.
#[test]
fn row_2978_a_start_that_ends_before_its_claim_names_the_reason_at_once() {
    let scratch = Scratch::new();
    let runtime = runtime();
    let store = scratch.store();
    fixture_event_catalog(&store);
    stage(&store);
    let (control, _observations) =
        make_control(&store, Arc::new(NativeFixture::compile().unwrap()));
    control.seed_dormant("alice", "installed");
    let trust = store.clone();
    let once = std::sync::Once::new();
    *control.lifecycle().0.start_checkpoint.lock().unwrap() = Some(Arc::new(move |at| {
        if at == StartCheckpoint::BeforeClaim {
            once.call_once(|| {
                trust
                    .mutate_app_publisher(
                        "alice",
                        AppPublisherMutation::Revoke {
                            publisher_id: "com.example".into(),
                            key_id: "state-key".into(),
                            expected_revision: 1,
                            decision: TrustDecision {
                                decision_id: "revoke-before-claim".into(),
                                authority_ref: "kernel-test".into(),
                            },
                            now_ms: 2,
                        },
                    )
                    .map(|_| ())
                    .unwrap();
            });
        }
    }));
    let error = runtime
        .block_on(async {
            tokio::time::timeout(
                Duration::from_secs(20),
                crate::runtime::app_on_demand::app_lease_on_demand(
                    &control,
                    &store,
                    "alice",
                    "installed",
                ),
            )
            .await
        })
        .expect("the call must not wait for a start that is over")
        .err()
        .expect("an App of an untrusted publisher does not start");
    assert!(
        error.to_string().contains("publisher is not trusted"),
        "{error}"
    );
    control.lifecycle().shutdown_blocking().unwrap();
}
