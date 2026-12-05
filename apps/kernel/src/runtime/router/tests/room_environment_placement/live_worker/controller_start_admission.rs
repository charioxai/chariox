#[cfg(all(feature = "native-display", target_os = "linux"))]
use super::controller_worker_mcp::prepare_cross_worker_room_display;
use super::*;
use crate::session::EnvironmentLifecycle;
#[cfg(all(feature = "native-display", target_os = "linux"))]
use base64::Engine as _;
use futures_util::FutureExt;

#[test]
fn room_start_admission_timeout_recovers_through_health_refresh() {
    run_test(start_admission_timeout_recovers);
}

#[test]
fn room_recovery_activation_preserves_focus_intent_across_relay_observations() {
    run_test(recovery_activation_preserves_focus);
}

async fn recovery_activation_preserves_focus() {
    let mut fixture = LiveWorker::start_configured(false, true).await;
    let assertions = std::panic::AssertUnwindSafe(async {
        fixture.create_slice().await;
        fixture
            .home
            .app
            .lock()
            .await
            .slices()
            .set_status("desktop", SliceStatus::Running, 1)
            .unwrap();
        let room = &fixture.rooms[0];
        dispatch_bind_room(&fixture.home, bind(room, "desktop"))
            .await
            .unwrap();
        dispatch_json(
            &fixture.home,
            json!({"StartRoomEnvironment": {
                "session_id": room, "viewport": {
                    "css_width": 1280, "css_height": 800, "device_scale_factor": 1,
                    "desktop_pixel_width": 1280, "desktop_pixel_height": 800
                }
            }}),
        )
        .await
        .unwrap();
        let runtime = &fixture.home.runtime_state;
        let mark = |target: &str| {
            std::collections::BTreeMap::from([(
                target.into(),
                ("app_1".into(), crate::session::AppPanelLayout::default()),
            )])
        };
        runtime
            .set_room_environment_app_tabs(room, mark("worker-tab"), true)
            .unwrap();
        let original = runtime
            .room_environment_snapshot(room)
            .unwrap()
            .focused_tab_id
            .unwrap();
        runtime.room_environment_prepare_app_recovery(room).unwrap();
        runtime
            .set_room_environment_app_tabs(room, Default::default(), true)
            .unwrap();
        runtime
            .reconcile_room_environment_controller_tabs(room, vec![], None)
            .unwrap();
        std::fs::write(
            fixture
                ._worker_state
                .root
                .join("recovery-blank-and-app-tabs"),
            "new physical pages",
        )
        .unwrap();
        let physical = runtime
            .reconcile_browser_controller_environment(room)
            .await
            .unwrap();
        let blank = physical.focused_tab_id.clone().unwrap();
        let observations = physical
            .tabs
            .iter()
            .map(|tab| {
                let binding = runtime
                    .room_environment_controller_tab_binding(room, &tab.tab_id)
                    .unwrap();
                crate::session::EnvironmentTabObservation {
                    runtime_target_id: binding.runtime_target_id,
                    document_id: binding.document_id,
                    url: tab.url.clone(),
                    title: tab.title.clone(),
                }
            })
            .collect::<Vec<_>>();
        // Publish a verified App binding, then execute the production restore
        // activation through the real encrypted home/worker controller route.
        runtime
            .set_room_environment_app_tabs(room, mark("worker-popup"), true)
            .unwrap();
        assert_eq!(
            runtime
                .room_environment_snapshot(room)
                .unwrap()
                .focused_tab_id
                .as_deref(),
            Some(original.as_str())
        );
        let activated = runtime
            .restore_browser_environment_tab_focus(room, &original)
            .await
            .unwrap();
        assert_eq!(activated.focused_tab_id.as_deref(), Some(original.as_str()));
        let chromium: serde_json::Value = serde_json::from_slice(
            &std::fs::read(fixture._worker_state.root.join("chromium-state.json")).unwrap(),
        )
        .unwrap();
        assert!(chromium["activateCount"].as_u64().unwrap() > 0);
        assert_eq!(chromium["focusedTarget"], "worker-popup");
        runtime
            .reconcile_room_environment_controller_tabs(
                room,
                observations.clone(),
                Some("worker-tab"),
            )
            .unwrap();
        assert_eq!(
            runtime
                .room_environment_snapshot(room)
                .unwrap()
                .focused_tab_id
                .as_deref(),
            Some(original.as_str()),
            "late startup-blank receipt must not erase recovery activation"
        );
        // The regular Tab path is still an explicit choice and cancels intent.
        runtime
            .manage_browser_environment_tab(
                room,
                "00000000000000000000000000000002",
                &blank,
                crate::runtime::browser_controller_tab::BrowserTabAction::Activate,
            )
            .await
            .unwrap();
        runtime
            .reconcile_room_environment_controller_tabs(room, observations, Some("worker-tab"))
            .unwrap();
        assert_eq!(
            runtime
                .room_environment_snapshot(room)
                .unwrap()
                .focused_tab_id
                .as_deref(),
            Some(blank.as_str())
        );
    })
    .catch_unwind()
    .await;
    let cleanup = fixture
        .worker
        .runtime_state
        .shutdown_browser_controller_process()
        .await;
    fixture.stop().await;
    cleanup.unwrap();
    if let Err(panic) = assertions {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn room_start_capture_failure_crosses_relay_and_recovers_through_health() {
    run_test(capture_failure_recovers);
}

async fn capture_failure_recovers() {
    let mut fixture = LiveWorker::start_configured(false, true).await;
    let assertions = std::panic::AssertUnwindSafe(async {
        fixture.create_slice().await;
        fixture
            .home
            .app
            .lock()
            .await
            .slices()
            .set_status("desktop", SliceStatus::Running, 1)
            .unwrap();
        let room = &fixture.rooms[0];
        dispatch_bind_room(&fixture.home, bind(room, "desktop"))
            .await
            .unwrap();
        dispatch_json(
            &fixture.home,
            json!({"StartRoomEnvironment": {
                "session_id": room, "viewport": {
                    "css_width": 1280, "css_height": 800, "device_scale_factor": 1,
                    "desktop_pixel_width": 1280, "desktop_pixel_height": 800
                }
            }}),
        )
        .await
        .unwrap();
        let runtime = &fixture.home.runtime_state;
        let before = runtime.room_environment_snapshot(room).unwrap();
        assert_eq!(before.lifecycle, EnvironmentLifecycle::Ready);
        runtime
            .transition_room_environment(room, EnvironmentLifecycle::Degraded)
            .unwrap();
        let fault = fixture
            ._worker_state
            .root
            .join("unavailable-canonical-capture");
        std::fs::write(&fault, "temporary capture loss").unwrap();
        let error = timeout(
            Duration::from_secs(35),
            runtime.finish_room_environment_controller_start(room, "test.start"),
        )
        .await
        .unwrap()
        .expect_err("worker capture is unavailable");
        assert!(
            matches!(error, DaemonError::RelayTransport {
            operation: "read relay peer response", ref code, ref message, ..
        } if code == "browser_controller_failed" && message.contains("failed with viewport_apply_failed:")),
            "{error}"
        );
        assert_eq!(
            runtime.room_environment_snapshot(room).unwrap().lifecycle,
            EnvironmentLifecycle::Degraded
        );
        std::fs::remove_file(fault).unwrap();
        runtime.schedule_room_environment_health_refresh(room);
        let recovered = timeout(Duration::from_secs(10), async {
            loop {
                let environment = runtime.room_environment_snapshot(room).unwrap();
                if environment.lifecycle == EnvironmentLifecycle::Ready {
                    break environment;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("normal health poll must recover the existing slice Room");
        assert_eq!(recovered.runtime_generation, before.runtime_generation);
        assert_eq!(recovered.tabs, before.tabs);
    })
    .catch_unwind()
    .await;
    let cleanup = fixture
        .worker
        .runtime_state
        .shutdown_browser_controller_process()
        .await;
    fixture.stop().await;
    cleanup.unwrap();
    if let Err(panic) = assertions {
        std::panic::resume_unwind(panic);
    }
}

async fn start_admission_timeout_recovers() {
    let mut fixture = LiveWorker::start_configured(false, true).await;
    let assertions = std::panic::AssertUnwindSafe(async {
        fixture.create_slice().await;
        let slices = fixture.home.app.lock().await.slices().clone();
        slices
            .set_status("desktop", SliceStatus::Running, 1)
            .unwrap();
        let room = &fixture.rooms[0];
        dispatch_bind_room(&fixture.home, bind(room, "desktop"))
            .await
            .unwrap();
        dispatch_json(
            &fixture.home,
            json!({"StartRoomEnvironment": {
                "session_id": room, "viewport": {
                    "css_width": 1280, "css_height": 800, "device_scale_factor": 1,
                    "desktop_pixel_width": 1280, "desktop_pixel_height": 800
                }
            }}),
        )
        .await
        .unwrap();
        let runtime = &fixture.home.runtime_state;
        let before = runtime.room_environment_snapshot(room).unwrap();
        assert_eq!(before.lifecycle, EnvironmentLifecycle::Ready);
        assert!(!before.tabs.is_empty());
        // A restored Room retains its runtime and Tabs while startup completes.
        runtime
            .transition_room_environment(room, EnvironmentLifecycle::Degraded)
            .unwrap();
        let route = slices
            .guard_environment_use("desktop", Some(room), "browser_controller.route")
            .unwrap();
        // Exercise the actual queue deadline and startup caller, without
        // injecting a fabricated transport error or replacing the worker.
        let error = timeout(
            crate::slice::ENVIRONMENT_USE_ADMISSION_TIMEOUT + Duration::from_secs(10),
            runtime.finish_room_environment_controller_start(room, "test.start"),
        )
        .await
        .unwrap()
        .expect_err("occupied route must expire before dispatch");
        assert!(matches!(error, DaemonError::LocalTransport {
            operation: "browser_controller.route", ref message,
        } if message == crate::slice::ENVIRONMENT_USE_ADMISSION_EXPIRED));
        assert_eq!(
            runtime.room_environment_snapshot(room).unwrap().lifecycle,
            EnvironmentLifecycle::Degraded
        );
        drop(route);
        runtime.schedule_room_environment_health_refresh(room);
        let recovered = timeout(Duration::from_secs(10), async {
            loop {
                let environment = runtime.room_environment_snapshot(room).unwrap();
                if environment.lifecycle == EnvironmentLifecycle::Ready {
                    break environment;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("normal health refresh must finish the existing Room start");
        assert_eq!(recovered.runtime_generation, before.runtime_generation);
        assert_eq!(recovered.tabs.len(), before.tabs.len());
        for (restored, original) in recovered.tabs.iter().zip(&before.tabs) {
            assert_eq!(restored.tab_id, original.tab_id);
            assert_eq!(restored.document_revision, original.document_revision);
        }
    })
    .catch_unwind()
    .await;
    let cleanup = fixture
        .worker
        .runtime_state
        .shutdown_browser_controller_process()
        .await;
    fixture.stop().await;
    cleanup.unwrap();
    if let Err(panic) = assertions {
        std::panic::resume_unwind(panic);
    }
}

// Row 497 review: the worker ran the kernel's codec probe before it spawned the controller, and a codec load that
// never ends held it there for the probe's whole 15 s deadline, the home's whole Acquire budget, so cold Room
// Browser startup failed at the home. The worker kernel now starts through its daemon lifecycle, which probes the
// codec once in the background: the Room is Ready and serves a still while that load is still blocked. (The probe
// is compiled into native-display kernels only.)
#[cfg(all(feature = "native-display", target_os = "linux"))]
#[test]
fn room_browser_starts_through_the_home_while_a_codec_load_never_ends() {
    crate::test_support::isolated_env_test!();
    run_test(starts_while_a_codec_load_never_ends);
}

#[cfg(all(feature = "native-display", target_os = "linux"))]
async fn starts_while_a_codec_load_never_ends() {
    let root = tempfile::tempdir().unwrap();
    let began = root.path().join("codec-load-began");
    let load = root.path().join("codec-load-never-ends");
    // The stand-in load blocks until the test releases it: the probe's detached thread cannot reap it once this test
    // process has exited, so the test releases it and waits for the probe to reap it, also when an assertion fails.
    let release = StandInCodecLoad {
        began: began.clone(),
        release: root.path().join("codec-load-release"),
    };
    std::fs::write(
        &load,
        format!(
            "#!/bin/sh\necho $$ > '{began}.tmp' && mv '{began}.tmp' '{began}'\nwhile [ ! -e '{release}' ]; do sleep 0.05; done\n",
            began = began.display(),
            release = release.release.display(),
        ),
    )
    .unwrap();
    // The worker's controller: the fixture controller behind the production stdio supervisor.
    let kernel = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let controller = root.path().join("controller");
    std::fs::write(
        &controller,
        format!(
            "#!/bin/sh\nexec node '{}' '{}' '{}'\n",
            kernel
                .join("src/runtime/router/tests/room_environment_placement/live_worker/controller.fixture.mjs")
                .display(),
            kernel.join("slice-linux-docker/docker").display(),
            root.path().join("controller.pid").display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        for script in [&load, &controller] {
            std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    std::env::set_var("CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER", &load);
    std::env::set_var("CHARIOX_BROWSER_CONTROLLER_NODE", &controller);
    std::env::set_var("CHARIOX_BROWSER_CONTROLLER_SCRIPT", "fixture");
    std::env::set_var("CHARIOX_BROWSER_CONTROLLER_COMMAND_TIMEOUT_MS", "3000");
    let mut fixture = LiveWorker::start_through_daemon_lifecycle().await;
    let check = std::panic::AssertUnwindSafe(async {
        let loading = timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(pid) = std::fs::read_to_string(&began) {
                    break pid.trim().parse::<u32>().unwrap();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the worker's daemon lifecycle starts the background codec load");
        let still_loading = || {
            std::fs::read_to_string(format!("/proc/{loading}/stat"))
                .is_ok_and(|stat| !stat.contains(") Z "))
        };
        let (room, attachment_id, _) = prepare_cross_worker_room_display(&fixture).await;
        let started = std::time::Instant::now();
        let environment = timeout(
            Duration::from_secs(40),
            dispatch_json(
                &fixture.home,
                json!({"StartRoomEnvironment": {"session_id": room, "viewport": {
                    "css_width": 1280, "css_height": 800, "device_scale_factor": 1,
                    "desktop_pixel_width": 1280, "desktop_pixel_height": 800
                }}}),
            ),
        )
        .await
        .expect("the start ends")
        .expect(
            "cold Room Browser startup through the home succeeds while the codec load never ends",
        );
        let environment = &environment["RoomEnvironmentUpdated"]["environment"];
        assert_eq!(environment["lifecycle"], "ready");
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "controller start waited {:?} inside the home's Acquire budget",
            started.elapsed()
        );
        // The controller serves the Room's stills.
        let tab = environment["focused_tab_id"].as_str().unwrap();
        let capture = dispatch_json(
            &fixture.home,
            json!({"RoomBrowserArtifact": {
                "session_id": room, "attachment_id": attachment_id, "tab_id": tab,
                "operation": {"action": "capture", "kind": "image", "browser_generation": 1,
                    "return_image_base64": true}
            }}),
        )
        .await
        .expect("the Room Browser serves a still");
        let still = base64::engine::general_purpose::STANDARD
            .decode(
                capture["RoomBrowserArtifact"]["result"]["payload"]["image_base64"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap();
        assert!(still.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(
            still_loading(),
            "the Room was Ready and served a still while the codec load was still blocked"
        );
    })
    .catch_unwind()
    .await;
    let cleanup = fixture
        .worker
        .runtime_state
        .shutdown_browser_controller_process()
        .await;
    fixture.stop().await;
    cleanup.unwrap();
    if let Err(panic) = check {
        std::panic::resume_unwind(panic);
    }
    assert!(
        release.release_and_wait(),
        "the probe reaps its released codec load"
    );
}

/// The cross-worker codec test's blocked stand-in load: dropping it releases the load and waits until the kernel's
/// probe has reaped it.
#[cfg(all(feature = "native-display", target_os = "linux"))]
struct StandInCodecLoad {
    began: std::path::PathBuf,
    release: std::path::PathBuf,
}

#[cfg(all(feature = "native-display", target_os = "linux"))]
impl StandInCodecLoad {
    /// Whether the load is gone (or never began) once released.
    fn release_and_wait(&self) -> bool {
        let _ = std::fs::write(&self.release, "");
        let Ok(pid) = std::fs::read_to_string(&self.began) else {
            return true;
        };
        let load = std::path::PathBuf::from(format!("/proc/{}", pid.trim()));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while load.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        !load.exists()
    }
}

#[cfg(all(feature = "native-display", target_os = "linux"))]
impl Drop for StandInCodecLoad {
    fn drop(&mut self) {
        self.release_and_wait();
    }
}
