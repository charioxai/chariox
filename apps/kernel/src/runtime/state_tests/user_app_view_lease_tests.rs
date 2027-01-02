//! A view the client renders itself ends when its client stops renewing the lease.
use super::*;
use crate::{
    runtime::{router::CommandRouter, user_app_views::CLIENT_LEASE},
    DaemonApp, DaemonConfig,
};
use std::{sync::Arc, time::Duration};
use tokio::sync::Mutex;

fn runtime() -> KernelRuntimeState {
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4).runtime_state()
}

/// Moves the virtual clock and lets the lease watchers it wakes run.
async fn pass(time: Duration) {
    tokio::time::advance(time).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

fn leased_view(runtime: &KernelRuntimeState) -> String {
    let views = runtime.app_control().user_views();
    let binding = AppViewBinding {
        owner: "alice".into(),
        installation: "installed".into(),
        generation: 1,
        panel: Default::default(),
        logical_tab: None,
    };
    let view = views.open("alice", binding, "lease").unwrap();
    assert!(views.lease("alice", &view.view_id, Instant::now()));
    let (state, owner, id) = (runtime.clone(), "alice".to_owned(), view.view_id.clone());
    tokio::spawn(async move { state.close_user_app_view_at_lapse(&owner, &id).await });
    view.view_id
}

#[tokio::test(start_paused = true)]
async fn a_view_whose_client_stops_renewing_is_closed_and_a_renewed_one_is_kept() {
    let runtime = runtime();
    let views = runtime.app_control().user_views().clone();
    let (renewed, abandoned) = (leased_view(&runtime), leased_view(&runtime));
    pass(CLIENT_LEASE * 3 / 4).await;
    assert!(views.renew("alice", &renewed, Instant::now()));
    pass(CLIENT_LEASE / 2).await;
    assert!(
        views.get("alice", &abandoned).is_none(),
        "no renewal for a whole lease: the kernel ended the view"
    );
    assert!(
        views.get("alice", &renewed).is_some(),
        "its client renewed it inside the lease"
    );
    pass(CLIENT_LEASE).await;
    assert!(
        views.get("alice", &renewed).is_none(),
        "the renewals stopped, and so did the view"
    );
    assert!(views.list("alice").is_empty());
}

#[tokio::test(start_paused = true)]
async fn closing_a_view_ends_its_lease_watch_without_a_second_close() {
    let runtime = runtime();
    let views = runtime.app_control().user_views().clone();
    let view = leased_view(&runtime);
    assert!(views.close("alice", &view));
    pass(CLIENT_LEASE * 2).await;
    assert!(views.list("alice").is_empty());
    assert_eq!(views.lease_deadline(&view), None);
}

#[tokio::test(start_paused = true)]
async fn row_3430_camera_viewfinder_requires_open_window_and_stops_on_last_window_close_or_lease_lapse(
) {
    use crate::runtime::{
        app_event_routing_broker::{RoutingHost, RoutingHostSlot},
        event_catalog_control::AegsManagementHttpClient,
    };
    use chariox_app_runtime::worker_peer::{BrokerCancellation, BrokerRequest};
    use chariox_kernel_state::runtime::app_device_camera_broker::AppDeviceCameraBroker;

    let runtime = runtime();
    let host = Arc::new(RoutingHost {
        state: runtime.clone(),
        management: AegsManagementHttpClient::default(),
    });
    let slot = RoutingHostSlot::default();
    slot.attach(&host);
    let broker = AppDeviceCameraBroker::new(true, "alice".into(), "installed".into(), slot);

    let req = |params: serde_json::Value| {
        let (_signal, cancellation) = BrokerCancellation::fixture();
        (
            _signal,
            BrokerRequest {
                id: "req-row-3430".into(),
                method: "device.camera".into(),
                params,
                deadline: tokio::time::Instant::now() + Duration::from_secs(5),
                cancellation,
                callers: vec![],
                open_calls: vec![],
            },
        )
    };

    // With zero open Camera windows, both start_viewfinder and preview_frame_only must be refused.
    let (_sig1, r1) = req(serde_json::json!({ "command": { "action": "start_viewfinder" } }));
    let err = broker
        .dispatch(r1)
        .await
        .expect_err("start_viewfinder without an open Camera window must be refused");
    assert_eq!(err.code, "CAMERA_VIEWFINDER_NO_WINDOW");

    let (_sig2, r2) = req(serde_json::json!({ "previewFrameOnly": true }));
    let err = broker
        .dispatch(r2)
        .await
        .expect_err("preview_frame_only without an open Camera window must be refused");
    assert_eq!(err.code, "CAMERA_VIEWFINDER_NO_WINDOW");

    // Once a Camera window view is open (dual-registered in both `user_views` and `views()`,
    // matching `open_user_app_view_with_lease`), viewfinder ownership is tracked and stops when
    // the last window closes (explicitly or after lease lapse on a broken connection).
    let open_dual_registered_view = |rt: &KernelRuntimeState| {
        let view_id = leased_view(rt);
        let (binding, _) = rt
            .app_control()
            .user_views()
            .get("alice", &view_id)
            .expect("leased view binding");
        rt.app_control()
            .views()
            .register(&view_id, &view_id, binding);
        view_id
    };
    let view = open_dual_registered_view(&runtime);
    assert!(runtime
        .app_control()
        .has_visible_app_view("alice", "installed"));
    runtime
        .app_control()
        .note_camera_viewfinder_owner("alice", "installed");

    // Simulate a broken connection: lease lapses and closes the last dual-registered Camera view.
    pass(CLIENT_LEASE * 2).await;
    assert!(!runtime
        .app_control()
        .has_visible_app_view("alice", "installed"));
    assert!(
        !runtime
            .app_control()
            .should_stop_camera_viewfinder_on_view_close("alice", "installed"),
        "lease-lapse close must already have stopped and cleared viewfinder ownership"
    );
    assert!(runtime
        .app_control()
        .user_views()
        .get("alice", &view)
        .is_none());

    // After the last Camera window is gone, start_viewfinder is refused again.
    let (_sig3, r3) = req(serde_json::json!({ "command": { "action": "start_viewfinder" } }));
    let err = broker
        .dispatch(r3)
        .await
        .expect_err("start_viewfinder after last Camera window closed must be refused");
    assert_eq!(err.code, "CAMERA_VIEWFINDER_NO_WINDOW");

    // Explicit close_user_app_view while StartViewfinder is in flight (TOCTOU race):
    // open a dual-registered view, race StartViewfinder against closing the view; either it
    // refuses before start or stops the viewfinder and refuses after `.await`, never leaving viewfinder open.
    let view2 = open_dual_registered_view(&runtime);
    let (_sig4, r4) = req(serde_json::json!({ "command": { "action": "start_viewfinder" } }));
    let start_fut = broker.dispatch(r4);
    runtime.close_user_app_view("alice", &view2);
    let race_res = start_fut.await;
    assert!(
        matches!(&race_res, Err(e) if e.code == "CAMERA_VIEWFINDER_NO_WINDOW"),
        "StartViewfinder racing with last window close must refuse with CAMERA_VIEWFINDER_NO_WINDOW, got: {race_res:?}"
    );
    assert!(
        !runtime
            .app_control()
            .should_stop_camera_viewfinder_on_view_close("alice", "installed"),
        "camera_viewfinder_owner must stay cleared after raced close"
    );
}
