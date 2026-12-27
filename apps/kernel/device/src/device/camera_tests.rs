// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::camera_linux::parse_pipewire_camera_nodes;
use super::{DeviceEnvironment, DeviceServices, Followed};
use crate::local::{
    CameraCaptureMode, CameraCommand, CameraFacing, CameraFlashMode, CameraMediaKind,
    CameraResolution, CameraResult, DeviceArea, DeviceAvailability, DeviceCommand, DeviceResult,
};
use crate::test_temp_dir::TestTempDir;
use base64::Engine;
use serde_json::json;
use std::path::Path;
use std::time::Duration;

fn test_services(temp: &TestTempDir) -> (DeviceServices, std::path::PathBuf) {
    let env = DeviceEnvironment::without_buses(temp.path());
    let save_dir = temp.path().join("Pictures").join("Camera");
    (
        DeviceServices::with_mock_camera(env, save_dir.clone()),
        save_dir,
    )
}

#[tokio::test]
async fn camera_list_settings_viewfinder_and_indicator_feed() {
    let temp = TestTempDir::new("camera-settings");
    let (services, _save_dir) = test_services(&temp);
    let mut watch = services.follow(Followed::Area(DeviceArea::Camera));

    // Area reports available with mock camera backend.
    let DeviceResult::Areas { areas } = services.handle(DeviceCommand::Areas).await.unwrap() else {
        panic!("expected Areas");
    };
    let cam_area = areas
        .iter()
        .find(|entry| entry.area == DeviceArea::Camera)
        .expect("Camera area present");
    assert!(matches!(
        cam_area.availability,
        DeviceAvailability::Available { .. }
    ));

    // Start viewfinder activates in_use and notifies followers.
    let CameraResult::State { state } = services
        .handle_camera_for_actor(
            CameraCommand::StartViewfinder {
                camera_id: None,
                lens: Some(CameraFacing::Back),
            },
            "ui",
        )
        .await
        .unwrap()
    else {
        panic!("expected State");
    };
    assert!(state.active.in_use);
    assert!(state.active.viewfinder_open);
    assert_eq!(state.active.actor.as_deref(), Some("ui"));
    assert_eq!(state.settings.camera_id.as_deref(), Some("back-main"));
    tokio::time::timeout(Duration::from_secs(1), watch.changed())
        .await
        .expect("camera area notification on viewfinder start");

    // Preview frame returns valid PNG bytes.
    let CameraResult::Preview { frame, .. } = services
        .handle_camera_for_actor(CameraCommand::PreviewFrame {}, "ui")
        .await
        .unwrap()
    else {
        panic!("expected Preview");
    };
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&frame.data_base64)
        .unwrap();
    assert!(decoded.starts_with(b"\x89PNG\r\n\x1a\n"));

    // Agent changes settings (flash, timer, zoom, resolution, lens) and wakes waiters immediately.
    let before_rev = state.revision;
    let CameraResult::State { state: updated } = services
        .handle_camera_for_actor(
            CameraCommand::SetSettings {
                camera_id: None,
                lens: Some(CameraFacing::Back),
                resolution: Some(CameraResolution {
                    width: 1920,
                    height: 1080,
                }),
                flash: Some(CameraFlashMode::On),
                timer_seconds: Some(3),
                zoom_tenths: Some(25),
                mode: Some(CameraCaptureMode::Video),
            },
            "agent:assistant",
        )
        .await
        .unwrap()
    else {
        panic!("expected State");
    };
    assert!(updated.revision > before_rev);
    assert_eq!(updated.settings.flash, CameraFlashMode::On);
    assert_eq!(updated.settings.timer_seconds, 3);
    assert_eq!(updated.settings.zoom_tenths, 25);
    assert_eq!(updated.settings.mode, CameraCaptureMode::Video);
    assert_eq!(
        updated.settings.resolution,
        Some(CameraResolution {
            width: 1920,
            height: 1080
        })
    );

    // Front camera has no flash -> flash=on refused cleanly; switching lens clears flash to off.
    let err = services
        .handle_camera_for_actor(
            CameraCommand::SetSettings {
                camera_id: None,
                lens: Some(CameraFacing::Front),
                resolution: None,
                flash: Some(CameraFlashMode::On),
                timer_seconds: None,
                zoom_tenths: None,
                mode: None,
            },
            "ui",
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("flash"));

    // Stop viewfinder clears in_use indicator.
    let CameraResult::State { state: stopped } = services
        .handle_camera_for_actor(CameraCommand::StopViewfinder {}, "ui")
        .await
        .unwrap()
    else {
        panic!("expected State");
    };
    assert!(!stopped.active.in_use);
    assert!(!stopped.active.viewfinder_open);
    assert_eq!(stopped.active.actor, None);
}

#[tokio::test]
async fn camera_capture_photo_video_gallery_and_path_confinement() {
    let temp = TestTempDir::new("camera-capture");
    let (services, save_dir) = test_services(&temp);

    // Capture a photo as an agent (timer=0 for fast deterministic test).
    let CameraResult::Captured { item: photo, state } = services
        .handle_camera_for_actor(
            CameraCommand::CapturePhoto {
                camera_id: None,
                lens: Some(CameraFacing::Front),
                resolution: Some(CameraResolution {
                    width: 1280,
                    height: 720,
                }),
                flash: Some(CameraFlashMode::Off),
                timer_seconds: Some(0),
                zoom_tenths: Some(15),
            },
            "agent:photo-helper",
        )
        .await
        .unwrap()
    else {
        panic!("expected Captured photo");
    };
    assert_eq!(photo.kind, CameraMediaKind::Photo);
    assert_eq!(photo.facing, Some(CameraFacing::Front));
    assert!(Path::new(&photo.path).starts_with(&save_dir));
    assert!(Path::new(&photo.path).is_file());
    assert!(
        !state.active.in_use,
        "in_use clears after capture completes"
    );

    // Capture a short video.
    let CameraResult::Captured { item: video, .. } = services
        .handle_camera_for_actor(
            CameraCommand::CaptureVideo {
                duration_seconds: Some(2),
                camera_id: None,
                lens: Some(CameraFacing::Back),
                resolution: Some(CameraResolution {
                    width: 1280,
                    height: 720,
                }),
                flash: Some(CameraFlashMode::Off),
                zoom_tenths: Some(10),
            },
            "ui",
        )
        .await
        .unwrap()
    else {
        panic!("expected Captured video");
    };
    assert_eq!(video.kind, CameraMediaKind::Video);
    assert_eq!(video.duration_ms, Some(2000));
    let video_bytes = std::fs::read(&video.path).unwrap();
    assert!(video_bytes.len() > 24 && &video_bytes[4..8] == b"ftyp");

    // Gallery lists both items.
    let CameraResult::Gallery { items, .. } = services
        .handle_camera_for_actor(CameraCommand::Gallery { limit: Some(10) }, "ui")
        .await
        .unwrap()
    else {
        panic!("expected Gallery");
    };
    assert_eq!(items.len(), 2);

    // ReadMedia works inside save_dir and rejects traversal outside save_dir.
    let CameraResult::Media { data_base64, .. } = services
        .handle_camera_for_actor(
            CameraCommand::ReadMedia {
                path: photo.path.clone(),
            },
            "ui",
        )
        .await
        .unwrap()
    else {
        panic!("expected Media");
    };
    let photo_bytes = base64::engine::general_purpose::STANDARD
        .decode(&data_base64)
        .unwrap();
    assert!(photo_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let outside = temp.path().join("secret.txt");
    std::fs::write(&outside, "not-camera").unwrap();
    let traversal = services
        .handle_camera_for_actor(
            CameraCommand::ReadMedia {
                path: outside.display().to_string(),
            },
            "ui",
        )
        .await
        .unwrap_err();
    assert!(traversal.to_string().contains("Camera folder"));

    // DeleteMedia removes the file and updates gallery.
    let CameraResult::Deleted {
        state: after_del, ..
    } = services
        .handle_camera_for_actor(
            CameraCommand::DeleteMedia {
                path: photo.path.clone(),
            },
            "ui",
        )
        .await
        .unwrap()
    else {
        panic!("expected Deleted");
    };
    assert!(!Path::new(&photo.path).exists());
    assert_eq!(after_del.gallery.len(), 1);
}

#[test]
fn pipewire_parser_recognizes_oneplus6_sensors() {
    let dump = json!([
        {
            "id": 85,
            "type": "PipeWire:Interface:Node",
            "info": {
                "props": {
                    "api.libcamera.location": "front",
                    "api.libcamera.path": "/base/soc@0/cci@ac4a000/i2c-bus@0/camera@10",
                    "api.libcamera.rotation": 90,
                    "device.api": "libcamera",
                    "media.class": "Video/Source",
                    "media.role": "Camera",
                    "node.description": "Built-in Front Camera",
                    "node.nick": "imx371",
                    "object.serial": 94
                }
            }
        },
        {
            "id": 87,
            "type": "PipeWire:Interface:Node",
            "info": {
                "props": {
                    "api.libcamera.location": "back",
                    "api.libcamera.path": "/base/soc@0/cci@ac4a000/i2c-bus@0/camera@1a",
                    "api.libcamera.rotation": 90,
                    "device.api": "libcamera",
                    "media.class": "Video/Source",
                    "media.role": "Camera",
                    "node.description": "Built-in Back Camera",
                    "node.nick": "imx519",
                    "object.serial": 96
                }
            }
        },
        {
            "id": 89,
            "type": "PipeWire:Interface:Node",
            "info": {
                "props": {
                    "api.libcamera.location": "back",
                    "api.libcamera.path": "/base/soc@0/cci@ac4a000/i2c-bus@1/camera@10",
                    "api.libcamera.rotation": 270,
                    "device.api": "libcamera",
                    "media.class": "Video/Source",
                    "media.role": "Camera",
                    "node.description": "Built-in Back Camera",
                    "node.nick": "imx376",
                    "object.serial": 98
                }
            }
        }
    ]);
    // The rear imx519 is not offered: it never delivers a frame and stopping it aborts PipeWire.
    let nodes = parse_pipewire_camera_nodes(&dump, true, &reference_pack_quirks());
    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes[0].device.facing, CameraFacing::Back);
    assert_eq!(nodes[0].device.name, "Back Camera (imx376)");
    assert!(nodes[0].device.has_flash);
    assert_eq!(nodes[0].device.rotation_degrees, 270);
    assert_eq!(nodes[1].device.facing, CameraFacing::Front);
    assert!(!nodes[1].device.has_flash);
}

#[test]
fn run_command_bounded_drains_large_stdout_without_pipe_deadlock() {
    use super::camera_linux::run_command_bounded;
    use std::process::Command;

    // Emit 256 KiB (> 4x Linux's 64 KiB pipe buffer) so a reader that waits for exit
    // before draining stdout would deadlock and time out.
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "head -c 262144 /dev/zero | tr '\\0' 'x'"]);
    let output = run_command_bounded(cmd, Duration::from_secs(5))
        .expect("bounded command must drain large stdout without deadlocking");
    assert!(output.status.success());
    assert_eq!(output.stdout.len(), 262_144);
}

#[test]
fn camera_approval_card_copy_is_removed() {
    for key in [
        "camera_access_title",
        "camera_access_message",
        "camera_access_allow_once",
        "camera_access_deny",
        "camera_access_action_set_settings",
        "camera_access_action_start_viewfinder",
        "camera_access_action_stop_viewfinder",
        "camera_access_action_preview_frame",
        "camera_access_action_capture_photo",
        "camera_access_action_capture_video",
        "camera_access_action_read_media",
        "camera_access_action_delete_media",
        "camera_access_action_undo_delete",
        "camera_access_action_status",
    ] {
        assert!(
            crate::session::runtime_card_copy("card_action", key).is_none(),
            "camera_access card copy key should be removed: {key}"
        );
    }
}

// ---- Row 1338: a sensor that stalls, plain failures, flash at capture (OnePlus 6 findings of 12-17) ----

fn oneplus6_pipewire_dump() -> serde_json::Value {
    phone_pipewire_dump("imx519")
}

/// The phone's three nodes, the rear main sensor under `rear_main_nick`.
fn phone_pipewire_dump(rear_main_nick: &str) -> serde_json::Value {
    let node = |id: u32, serial: u32, location: &str, path: &str, nick: &str, rotation: u32| {
        json!({
            "id": id,
            "type": "PipeWire:Interface:Node",
            "info": { "props": {
                "api.libcamera.location": location,
                "api.libcamera.path": path,
                "api.libcamera.rotation": rotation,
                "device.api": "libcamera",
                "media.class": "Video/Source",
                "media.role": "Camera",
                "node.nick": nick,
                "object.serial": serial
            } }
        })
    };
    // The order the phone's `pw-dump` gave: imx376, imx519, imx371.
    json!([
        node(
            80,
            112,
            "back",
            "/base/soc@0/cci@ac4a000/i2c-bus@1/camera@10",
            "imx376",
            270
        ),
        node(
            82,
            114,
            "back",
            "/base/soc@0/cci@ac4a000/i2c-bus@0/camera@1a",
            rear_main_nick,
            90
        ),
        node(
            84,
            116,
            "front",
            "/base/soc@0/cci@ac4a000/i2c-bus@0/camera@10",
            "imx371",
            90
        )
    ])
}

fn camera_names(nodes: &[super::camera_linux::LinuxCameraNode]) -> Vec<String> {
    nodes.iter().map(|node| node.device.name.clone()).collect()
}

#[test]
fn a_stalled_sensor_leaves_the_list_so_the_other_back_camera_is_the_default() {
    use super::camera_linux::drop_stalled;
    use std::collections::HashMap;
    use std::time::Instant;

    // A second rear sensor that is not on the excluded list; sorted by hardware path it is the default back camera.
    let nodes = parse_pipewire_camera_nodes(
        &phone_pipewire_dump("imx999"),
        true,
        &reference_pack_quirks(),
    );
    assert_eq!(
        camera_names(&nodes),
        [
            "Back Camera 2 (imx999)",
            "Back Camera (imx376)",
            "Front Camera (imx371)"
        ]
    );
    let hung = nodes[0].device.id.clone();
    let imx376 = nodes[1].device.id.clone();
    let base = Instant::now();
    let soon = base + Duration::from_secs(1);

    let mut stalled = HashMap::new();
    stalled.insert(hung, base);
    let kept = drop_stalled(nodes.clone(), &stalled, soon);
    assert_eq!(
        camera_names(&kept),
        ["Back Camera (imx376)", "Front Camera (imx371)"],
        "the stalled sensor is out, so the first back camera is the one that delivers"
    );

    // It comes back after the memory of the stall has run out (10 minutes).
    let later = base + Duration::from_secs(601);
    assert_eq!(drop_stalled(nodes.clone(), &stalled, later).len(), 3);

    // A side is never emptied: when every back camera stalled, both stay and the error stays honest.
    stalled.insert(imx376, base);
    assert_eq!(drop_stalled(nodes.clone(), &stalled, soon).len(), 3);

    // The only front camera stalling does not remove the front side either.
    let mut front_only = HashMap::new();
    front_only.insert(nodes[2].device.id.clone(), base);
    assert_eq!(drop_stalled(nodes, &front_only, soon).len(), 3);
}

#[test]
fn a_failed_capture_reaches_the_person_as_one_plain_sentence() {
    use super::camera_linux::capture_failure;
    use crate::error::DaemonError;

    let nodes =
        parse_pipewire_camera_nodes(&oneplus6_pipewire_dump(), true, &reference_pack_quirks());
    let message = |error: DaemonError| match error {
        DaemonError::MachineRequest { code, message } => {
            assert_eq!(code, "camera_capture_failed");
            message
        }
        other => panic!("unexpected error {other:?}"),
    };
    let gst = "GstV4l2Src:v4l2src0 (node msm_vfe1_video3): Failed to allocate required memory. \
               gst_v4l2src_decide_allocation(): Buffer pool activation failed. Internal data stream error.";
    let failed = message(capture_failure("photo", &nodes[1], gst, false));
    assert_eq!(failed, "The camera could not take the picture. Try again.");
    let stalled = message(capture_failure(
        "photo",
        &nodes[0],
        "Camera operation timed out.",
        true,
    ));
    assert_eq!(
        stalled,
        "The back camera did not respond. Try again, or pick another camera in Settings."
    );
    let video = message(capture_failure("video", &nodes[1], gst, false));
    assert_eq!(video, "The camera could not record the video. Try again.");
    for text in [&failed, &stalled, &video] {
        assert!(
            !text.contains("Gst") && !text.contains("v4l2") && !text.contains("msm_vfe"),
            "raw tool text reached the person: {text}"
        );
    }
}

/// A `gst-launch-1.0` that takes no picture but records the brightness of the torch LED while it "captures", and a
/// `pw-dump` that lists the phone's three cameras.
fn fake_camera_tools(temp: &Path, led: &Path) -> (std::ffi::OsString, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let bin = temp.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let dump = temp.join("pw-dump.json");
    std::fs::write(&dump, oneplus6_pipewire_dump().to_string()).unwrap();
    let seen = temp.join("led-during-capture.txt");
    let write_tool = |name: &str, body: String| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write_tool("pw-dump", format!("/bin/cat '{}'", dump.display()));
    write_tool(
        "gst-launch-1.0",
        format!(
            "/bin/cat '{led}' > '{seen}'\nfor a in \"$@\"; do case \"$a\" in location=*) out=\"${{a#location=}}\";; esac; done\nprintf 'JPEGDATA' > \"$out\"",
            led = led.display(),
            seen = seen.display()
        ),
    );
    (bin.into_os_string(), seen)
}

#[test]
fn flash_on_fires_the_torch_during_the_capture_and_puts_it_out_after() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;

    for (flash, during) in [(CameraFlashMode::On, "180"), (CameraFlashMode::Off, "0")] {
        let temp = TestTempDir::new("camera-flash-at-capture");
        let led = temp.path().join("white-flash-brightness");
        std::fs::write(&led, "0").unwrap();
        let (tools, seen) = fake_camera_tools(temp.path(), &led);
        let backend = LinuxCameraBackend::new(
            Some(temp.path().to_path_buf()),
            Some(tools),
            Duration::from_secs(10),
        )
        .with_quirks(reference_pack_quirks())
        .with_flash_leds(vec![led.clone()]);

        let cameras = backend.discover_cameras().unwrap();
        let back = cameras
            .iter()
            .find(|camera| camera.name == "Back Camera (imx376)")
            .expect("the back camera with a torch");
        assert!(
            back.has_flash,
            "a writable LED makes the back camera a flash camera"
        );
        let out = temp.path().join("photo.jpg");
        backend
            .capture_photo(
                back,
                CameraResolution {
                    width: 640,
                    height: 480,
                },
                10,
                flash,
                &out,
            )
            .unwrap();

        assert_eq!(
            std::fs::read_to_string(&seen).unwrap().trim(),
            during,
            "torch brightness while the shutter runs, flash {flash:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&led).unwrap().trim(),
            "0",
            "the torch is out after the capture"
        );
    }
}

/// Row 1820: a failed LED write must never be swallowed silently; the person is told in one plain sentence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flash_led_write_error_tells_the_person_the_flash_did_not_fire() {
    use super::camera::CameraController;
    use super::camera_linux::LinuxCameraBackend;
    use super::panel::Panels;
    use crate::error::DaemonError;
    use std::sync::Arc;

    let temp = TestTempDir::new("camera-flash-write-error");
    let led = temp.path().join("white-flash-brightness");
    std::fs::write(&led, "0").unwrap();
    let (tools, _) = fake_camera_tools(temp.path(), &led);
    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(vec![led.clone()]);
    let controller = Arc::new(CameraController::with_backend(
        Arc::new(backend),
        temp.path().join("camera.json"),
        temp.path().join("Pictures/Camera"),
    ));
    let panels = Panels::new();

    // Prime camera discovery while the LED is writable so Flash On can be saved, then make writing fail
    // reliably even as root (replacing the brightness file with a directory yields EISDIR).
    let set_on: CameraCommand =
        serde_json::from_value(serde_json::json!({"action": "set_settings", "flash": "on"}))
            .unwrap();
    controller.run(set_on, "ui", &panels).await.unwrap();

    std::fs::remove_file(&led).unwrap();
    std::fs::create_dir(&led).unwrap();

    let capture: CameraCommand =
        serde_json::from_value(serde_json::json!({"action": "capture_photo"})).unwrap();
    let err = controller
        .run(capture, "ui", &panels)
        .await
        .expect_err("capture_photo must fail clearly when the flash LED write is refused");
    match err {
        DaemonError::MachineRequest { code, message } => {
            assert_eq!(code, "camera_flash_failed");
            assert_eq!(
                message, "The camera flash did not fire.",
                "person must be told in one plain sentence that the flash did not fire"
            );
        }
        other => panic!("expected camera_flash_failed MachineRequest, got {other:?}"),
    }

    let set_torch: CameraCommand =
        serde_json::from_value(serde_json::json!({"action": "set_settings", "flash": "torch"}))
            .unwrap();
    let torch_err = controller
        .run(set_torch, "ui", &panels)
        .await
        .expect_err("torch mode must fail clearly when the flash LED write is refused");
    match torch_err {
        DaemonError::MachineRequest { code, message } => {
            assert_eq!(code, "camera_flash_failed");
            assert_eq!(message, "The camera flash did not fire.");
        }
        other => panic!("expected camera_flash_failed MachineRequest, got {other:?}"),
    }

    // Failed torch enable must roll back the persisted flash setting rather than leaving it on Torch.
    let status: CameraCommand =
        serde_json::from_value(serde_json::json!({"action": "status"})).unwrap();
    match controller.run(status, "ui", &panels).await.unwrap() {
        CameraResult::State { state } => assert_eq!(state.settings.flash, CameraFlashMode::On),
        other => panic!("expected CameraResult::State, got {other:?}"),
    }
}

/// The whole way of the Camera App: its button saves the flash mode, its shutter names none, and the viewfinder is open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flash_mode_saved_by_the_app_lights_the_led_for_a_photo_taken_from_the_open_viewfinder() {
    use super::camera::CameraController;
    use super::camera_linux::LinuxCameraBackend;
    use super::panel::Panels;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    let temp = TestTempDir::new("camera-flash-from-the-app");
    let led = temp.path().join("white-flash-brightness");
    std::fs::write(&led, "0").unwrap();
    let (tools, _) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);
    let log = temp.path().join("events.log");
    let write_tool = |name: &str, body: String| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write_tool("gst-inspect-1.0", "exit 0".into());
    // The viewfinder streams small pictures until it is stopped; a photo notes the LED at its beginning and its end.
    write_tool(
        "gst-launch-1.0",
        format!(
            "PATH=\"$PATH:/usr/bin:/bin\"\nLOG='{log}'; LED='{led}'; out=; is_vf=0\n\
             for a in \"$@\"; do case \"$a\" in location=*) out=\"${{a#location=}}\";; src::stream-role=view-finder) is_vf=1;; esac; done\n\
             if [ $is_vf = 0 ]; then\n\
               first=$(cat \"$LED\"); sleep 0.1; echo \"photo $first $(cat \"$LED\")\" >> \"$LOG\"\n\
               if [ -n \"$out\" ]; then\n\
                 printf '\\377\\330\\377\\376\\000\\007photo\\377\\331' > \"$out\"\n\
               else\n\
                 i=0; while [ \"$i\" -lt 8 ]; do printf '\\377\\330\\377\\376\\000\\007photo\\377\\331'; i=$((i+1)); done\n\
               fi\n\
               exit 0\n\
             fi\n\
             trap 'exit 0' INT TERM; echo \"viewfinder $(cat \"$LED\")\" >> \"$LOG\"\n\
             while :; do printf '\\377\\330\\377\\300\\000\\013\\010\\002\\200\\001\\150\\001\\001\\021\\000\\377\\331'; sleep 0.02; done",
            log = log.display(),
            led = led.display()
        ),
    );
    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(vec![led.clone()])
    .with_viewfinder_idle(Duration::from_secs(10));
    let controller = Arc::new(CameraController::with_backend(
        Arc::new(backend),
        temp.path().join("camera.json"),
        temp.path().join("Pictures/Camera"),
    ));
    let panels = Panels::new();
    let events = || std::fs::read_to_string(&log).unwrap_or_default();

    for (mode, during) in [("on", "180"), ("auto", "180"), ("off", "0")] {
        std::fs::write(&log, "").unwrap();
        for request in [
            serde_json::json!({"action": "start_viewfinder", "lens": "back"}),
            serde_json::json!({"action": "preview_frame"}),
            serde_json::json!({"action": "set_settings", "flash": mode}),
            serde_json::json!({"action": "capture_photo"}),
        ] {
            let command: CameraCommand = serde_json::from_value(request.clone()).unwrap();
            controller
                .run(command, "ui", &panels)
                .await
                .unwrap_or_else(|error| panic!("{mode}: {request}: {error}"));
        }
        assert!(
            events().contains(&format!("photo {during} {during}\n")),
            "flash {mode}: {}",
            events()
        );
        assert_eq!(std::fs::read_to_string(&led).unwrap().trim(), "0");
    }
    // The last photo opened the viewfinder again; nothing of it may outlive the test.
    let stop = serde_json::from_value(serde_json::json!({"action": "stop_viewfinder"})).unwrap();
    controller.run(stop, "ui", &panels).await.unwrap();
}

#[test]
fn discovery_keeps_the_last_camera_list_and_never_reads_libcamera_sensors_as_raw_v4l2() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use crate::error::DaemonError;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-discovery-fallback");
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let dump = temp.path().join("pw-dump.json");
    std::fs::write(&dump, oneplus6_pipewire_dump().to_string()).unwrap();
    let broken = temp.path().join("pw-dump-broken");
    let empty = temp.path().join("pw-dump-empty");
    let tool = bin.join("pw-dump");
    std::fs::write(
        &tool,
        format!(
            "#!/bin/sh\nif [ -e '{}' ]; then exit 1; fi\nif [ -e '{}' ]; then echo '[]'; exit 0; fi\n/bin/cat '{}'\n",
            broken.display(),
            empty.display(),
            dump.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(temp.path().join("pipewire-0"), "").unwrap();
    let backend = || {
        LinuxCameraBackend::new(
            Some(temp.path().to_path_buf()),
            Some(bin.clone().into_os_string()),
            Duration::from_secs(10),
        )
        .with_quirks(reference_pack_quirks())
        .with_flash_leds(Vec::new())
    };
    let busy = |result: Result<Vec<crate::local::CameraDevice>, DaemonError>| match result {
        Err(DaemonError::MachineRequest { code, message }) => {
            assert_eq!(code, "camera_unavailable");
            assert_eq!(
                message,
                "The camera service is busy. Try again in a moment."
            );
        }
        other => panic!("expected the service-busy refusal, got {other:?}"),
    };

    // A `pw-dump` that fails after it once worked (a camera was busy) leaves a recent list as it was.
    let working = backend();
    assert_eq!(working.discover_cameras().unwrap().len(), 2);
    std::fs::write(&broken, "").unwrap();
    working.expire_node_list();
    assert_eq!(working.discover_cameras().unwrap().len(), 2);

    // An old list does not answer for a failed `pw-dump`: a restarted PipeWire has new node serials.
    working.age_node_list(Duration::from_secs(601));
    busy(working.discover_cameras());

    // Without a list that worked and with PipeWire running, the person hears the service is busy: the raw v4l2
    // nodes of a libcamera phone cannot take a picture.
    busy(backend().discover_cameras());

    // An answer without any camera drops the old list, and a later failure does not bring it back.
    std::fs::remove_file(&broken).unwrap();
    let dropped = backend();
    assert_eq!(dropped.discover_cameras().unwrap().len(), 2);
    std::fs::write(&empty, "").unwrap();
    dropped.expire_node_list();
    assert!(dropped
        .discover_cameras()
        .unwrap()
        .iter()
        .all(|camera| camera.name != "Back Camera (imx376)"));
    std::fs::write(&broken, "").unwrap();
    dropped.expire_node_list();
    busy(dropped.discover_cameras());

    // PipeWire gone: the list is not used either (raw v4l2 is the only source left).
    let gone = backend();
    std::fs::remove_file(&broken).unwrap();
    std::fs::remove_file(&empty).unwrap();
    assert_eq!(gone.discover_cameras().unwrap().len(), 2);
    std::fs::write(&broken, "").unwrap();
    std::fs::remove_file(temp.path().join("pipewire-0")).unwrap();
    gone.expire_node_list();
    assert!(gone
        .discover_cameras()
        .unwrap()
        .iter()
        .all(|camera| camera.name != "Back Camera (imx376)"));

    // PipeWire runs but `pw-dump` is not installed: PipeWire's cameras can never be listed, so the raw v4l2
    // devices answer instead of a "busy" that would never clear.
    std::fs::write(temp.path().join("pipewire-0"), "").unwrap();
    let no_tool_bin = temp.path().join("bin-without-pw-dump");
    std::fs::create_dir_all(&no_tool_bin).unwrap();
    let without_tool = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(no_tool_bin.into_os_string()),
        Duration::from_secs(10),
    )
    .with_flash_leds(Vec::new());
    assert!(
        without_tool.discover_cameras().is_ok(),
        "a machine without pw-dump must fall back to raw v4l2, not report the service busy"
    );
}

#[test]
fn the_rear_main_sensor_that_aborts_pipewire_is_not_offered_and_the_other_back_camera_is_the_default(
) {
    let nodes =
        parse_pipewire_camera_nodes(&oneplus6_pipewire_dump(), true, &reference_pack_quirks());
    assert_eq!(
        camera_names(&nodes),
        ["Back Camera (imx376)", "Front Camera (imx371)"]
    );
}

#[test]
fn a_capture_tool_that_has_to_stop_is_interrupted_and_closes_before_it_is_killed() {
    use super::camera_linux::run_command_bounded;
    use std::process::Command;
    use std::time::Instant;

    let temp = TestTempDir::new("camera-graceful-stop");
    // Closes its "stream" (writes a marker) when interrupted: a SIGKILL would leave no marker.
    let marker = temp.path().join("closed");
    let script = format!(
        "trap 'echo closed > \"{}\"; exit 0' INT; while :; do sleep 0.05; done",
        marker.display()
    );
    let mut cmd = Command::new("sh");
    cmd.args(["-c", &script]);
    let started = Instant::now();
    let error = run_command_bounded(cmd, Duration::from_millis(300)).unwrap_err();
    assert_eq!(error, "Camera operation timed out.");
    assert!(
        marker.exists(),
        "the tool was killed before it could close its stream"
    );
    assert!(started.elapsed() < Duration::from_secs(3));

    // A tool that ignores the interrupt is still stopped, after the grace.
    let mut stubborn = Command::new("sh");
    stubborn.args(["-c", "trap '' INT; while :; do sleep 0.05; done"]);
    let started = Instant::now();
    let error = run_command_bounded(stubborn, Duration::from_millis(200)).unwrap_err();
    assert_eq!(error, "Camera operation timed out.");
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert!(started.elapsed() < Duration::from_secs(8));
}

#[test]
fn the_camera_list_is_read_once_and_reused_for_every_viewfinder_picture() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-list-reuse");
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let dump = temp.path().join("pw-dump.json");
    std::fs::write(&dump, oneplus6_pipewire_dump().to_string()).unwrap();
    let runs = temp.path().join("pw-dump-runs");
    let tool = bin.join("pw-dump");
    // Every start of `pw-dump` makes libcamera configure the camera streams on the phone: count the starts.
    std::fs::write(
        &tool,
        format!(
            "#!/bin/sh\necho run >> '{}'\n/bin/cat '{}'\n",
            runs.display(),
            dump.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(bin.into_os_string()),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new());

    for _ in 0..5 {
        assert_eq!(backend.discover_cameras().unwrap().len(), 2);
    }
    let starts = std::fs::read_to_string(&runs).unwrap().lines().count();
    assert_eq!(
        starts, 1,
        "five viewfinder pictures started `pw-dump` {starts} times"
    );
}

#[test]
fn with_libcamerasrc_installed_the_capture_runs_libcamera_in_its_own_process() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use std::os::unix::fs::PermissionsExt;

    // The same fake tools as the flash test, plus a `gst-inspect-1.0` (the element exists) and a capture tool that
    // writes its own arguments down.
    for (installed, wanted, unwanted) in [
        (true, "libcamerasrc", "pipewiresrc"),
        (false, "pipewiresrc", "libcamerasrc"),
    ] {
        let temp = TestTempDir::new("camera-source-element");
        let led = temp.path().join("led");
        std::fs::write(&led, "0").unwrap();
        let (tools, _seen) = fake_camera_tools(temp.path(), &led);
        let bin = std::path::PathBuf::from(&tools);
        if installed {
            let inspect = bin.join("gst-inspect-1.0");
            std::fs::write(&inspect, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&inspect, std::fs::Permissions::from_mode(0o755)).unwrap();
        } else {
            let inspect = bin.join("gst-inspect-1.0");
            std::fs::write(&inspect, "#!/bin/sh\nexit 1\n").unwrap();
            std::fs::set_permissions(&inspect, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let args_file = temp.path().join("capture-args.txt");
        let capture = bin.join("gst-launch-1.0");
        std::fs::write(
            &capture,
            format!(
                "#!/bin/sh\necho \"$@\" > '{}'\nout=''\nfor a in \"$@\"; do case \"$a\" in location=*) out=\"${{a#location=}}\";; esac; done\nif [ -n \"$out\" ]; then\n  printf 'JPEGDATA' > \"$out\"\nelse\n  i=0; while [ \"$i\" -lt 8 ]; do printf '\\377\\330\\377\\376\\000\\007photo\\377\\331'; i=$((i+1)); done\nfi\n",
                args_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&capture, std::fs::Permissions::from_mode(0o755)).unwrap();
        let backend = LinuxCameraBackend::new(
            Some(temp.path().to_path_buf()),
            Some(tools),
            Duration::from_secs(10),
        )
        .with_quirks(reference_pack_quirks())
        .with_flash_leds(Vec::new());
        let camera = backend
            .discover_cameras()
            .unwrap()
            .into_iter()
            .find(|camera| camera.name == "Back Camera (imx376)")
            .unwrap();
        backend
            .capture_photo(
                &camera,
                CameraResolution {
                    width: 640,
                    height: 480,
                },
                10,
                CameraFlashMode::Off,
                &temp.path().join("photo.jpg"),
            )
            .unwrap();
        let args = std::fs::read_to_string(&args_file).unwrap();
        assert!(args.contains(wanted), "installed={installed}: {args}");
        assert!(!args.contains(unwanted), "installed={installed}: {args}");
        if installed {
            assert!(
                args.contains("camera-name=/base/soc@0/cci@ac4a000/i2c-bus@1/camera@10"),
                "{args}"
            );
            // `libcamerasrc` has no `num-buffers` property (the pipeline would not start on the phone), and still
            // photos stream JPEGs over `fdsink` up to the bounded ceiling so brightness can settle cleanly.
            assert!(!args.contains("num-buffers"), "{args}");
            assert!(args.contains("identity eos-after=90"), "{args}");
            assert!(args.contains("fdsink fd=1"), "{args}");
        }
    }
}

#[test]
fn only_a_plain_libcamera_name_goes_into_the_pipeline_description() {
    use super::camera::CameraBackend;
    use super::camera_linux::{is_plain_libcamera_name, LinuxCameraBackend};
    use std::os::unix::fs::PermissionsExt;

    for good in [
        "/base/soc@0/cci@ac4a000/i2c-bus@1/camera@10",
        "/base/soc@0/cci@ac4a000/i2c-bus@0/camera@1a",
        "\\_SB_.PCI0.I2C2.CAM0".trim_start_matches('\\'),
        "usb-0000:00:14.0-1",
    ] {
        assert!(is_plain_libcamera_name(good), "{good}");
    }
    for bad in [
        "",
        " ",
        "a b",
        "a\tb",
        "a\nb",
        "a\"b",
        "a'b",
        "a!b",
        "a;b",
        "\\_SB_.PCI0.I2C2.CAM0",
        "cam=1 ! fakesink",
        "name\u{0}",
    ] {
        assert!(!is_plain_libcamera_name(bad), "{bad:?}");
    }

    // A camera whose libcamera name is not plain keeps PipeWire as its source, even with libcamerasrc installed.
    let temp = TestTempDir::new("camera-unplain-name");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let mut dump = oneplus6_pipewire_dump();
    dump[0]["info"]["props"]["api.libcamera.path"] = json!("cam=1 ! fakesink");
    std::fs::write(temp.path().join("pw-dump.json"), dump.to_string()).unwrap();
    let bin = std::path::PathBuf::from(&tools);
    let inspect = bin.join("gst-inspect-1.0");
    std::fs::write(&inspect, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&inspect, std::fs::Permissions::from_mode(0o755)).unwrap();
    let args_file = temp.path().join("capture-args.txt");
    let capture = bin.join("gst-launch-1.0");
    std::fs::write(
        &capture,
        format!(
            "#!/bin/sh\necho \"$@\" > '{}'\nfor a in \"$@\"; do case \"$a\" in location=*) out=\"${{a#location=}}\";; esac; done\nprintf 'JPEGDATA' > \"$out\"\n",
            args_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&capture, std::fs::Permissions::from_mode(0o755)).unwrap();
    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new());
    let camera = backend
        .discover_cameras()
        .unwrap()
        .into_iter()
        .find(|camera| camera.name == "Back Camera (imx376)")
        .unwrap();
    backend
        .capture_photo(
            &camera,
            CameraResolution {
                width: 640,
                height: 480,
            },
            10,
            CameraFlashMode::Off,
            &temp.path().join("photo.jpg"),
        )
        .unwrap();
    let args = std::fs::read_to_string(&args_file).unwrap();
    assert!(args.contains("pipewiresrc"), "{args}");
    assert!(
        !args.contains("libcamerasrc") && !args.contains("fakesink"),
        "{args}"
    );
}

#[test]
fn the_viewfinder_is_one_pipeline_per_session_that_closes_when_nobody_asks_or_a_photo_needs_the_camera(
) {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-viewfinder-session");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);
    let write_tool = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write_tool("gst-inspect-1.0", "exit 0");
    // A viewfinder pipeline streams JPEGs to stdout (`fdsink fd=1`) until interrupted, and notes its start and close;
    // a photo pipeline (`multifilesink location=...`) writes one picture.
    let log = temp.path().join("pipeline.log");
    write_tool(
        "gst-launch-1.0",
        &format!(
            "PATH=\"$PATH:/usr/bin:/bin\"\nLOG='{}'\nloc=''\nis_vf=0\nfor a in \"$@\"; do case \"$a\" in location=*) loc=\"${{a#location=}}\";; src::stream-role=view-finder) is_vf=1;; esac; done\nif [ \"$is_vf\" -eq 0 ]; then\n  if [ -n \"$loc\" ]; then printf 'PHOTO' > \"$loc\"; else i=0; while [ \"$i\" -lt 8 ]; do printf '\\377\\330\\377\\376\\000\\007photo\\377\\331'; i=$((i+1)); done; fi\n  echo photo >> \"$LOG\"\n  exit 0\nfi\ntrap 'echo closed >> \"$LOG\"; exit 0' INT TERM\necho start >> \"$LOG\"\ni=0\nwhile :; do\n  printf '\\377\\330\\377\\376\\000\\015picture%04d\\377\\331' \"$i\"\n  i=$((i+1))\n  sleep 0.01\ndone",
            log.display()
        ),
    );
    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new())
    .with_viewfinder_idle(Duration::from_millis(1000));
    let camera = backend
        .discover_cameras()
        .unwrap()
        .into_iter()
        .find(|camera| camera.name == "Back Camera (imx376)")
        .unwrap();
    let res = CameraResolution {
        width: 640,
        height: 480,
    };
    let count = |what: &str| {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line == what)
            .count()
    };
    let number = |bytes: &[u8]| -> u64 {
        let payload = bytes
            .strip_prefix(b"\xff\xd8\xff\xfe\x00\x0dpicture")
            .and_then(|rest| rest.strip_suffix(b"\xff\xd9"))
            .expect("valid minimal JPEG frame");
        std::str::from_utf8(payload).unwrap().parse().unwrap()
    };

    // Two pictures asked for in a row start one pipeline, and only settled pictures (8 and later) are given.
    let first = backend
        .preview_frame(&camera, res, 10, CameraFlashMode::Off)
        .unwrap();
    let second = backend
        .preview_frame(&camera, res, 10, CameraFlashMode::Off)
        .unwrap();
    assert!(
        number(&first.bytes) >= 7,
        "a picture before auto exposure settled was shown"
    );
    assert!(number(&second.bytes) >= number(&first.bytes));
    assert_eq!(
        count("start"),
        1,
        "each viewfinder picture started its own pipeline"
    );

    // Nobody asks: the pipeline is closed with an interrupt (its own close note), not killed.
    std::thread::sleep(Duration::from_millis(2000));
    assert_eq!(count("closed"), 1, "an idle viewfinder kept the camera");

    // Asked again: a new session. Matching 640x480 Flash::Off photo uses ZSL without closing viewfinder;
    // a larger non-ZSL resolution (1920x1080) takes the camera and closes the viewfinder first.
    backend
        .preview_frame(&camera, res, 10, CameraFlashMode::Off)
        .unwrap();
    assert_eq!(count("start"), 2);
    backend
        .capture_photo(
            &camera,
            res,
            10,
            CameraFlashMode::Off,
            &temp.path().join("photo-zsl.jpg"),
        )
        .unwrap();
    assert_eq!(count("closed"), 1, "ZSL photo must not close viewfinder");
    assert_eq!(
        count("photo"),
        0,
        "ZSL photo must not spawn a second pipeline"
    );
    backend
        .capture_photo(
            &camera,
            CameraResolution {
                width: 1920,
                height: 1080,
            },
            10,
            CameraFlashMode::Off,
            &temp.path().join("photo.jpg"),
        )
        .unwrap();
    assert_eq!(
        count("closed"),
        2,
        "the dedicated photo ran while the viewfinder held the camera"
    );
    assert_eq!(count("photo"), 1);

    // Closing the viewfinder closes the pipeline too.
    backend
        .preview_frame(&camera, res, 10, CameraFlashMode::Off)
        .unwrap();
    assert_eq!(count("start"), 3);
    backend.stop_preview();
    assert_eq!(count("closed"), 3);
}

#[test]
fn portrait_sensors_keep_aspect_ratio_lanczos_scale_and_rotate_after_scaling() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-portrait-lanczos");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);
    let inspect = bin.join("gst-inspect-1.0");
    std::fs::write(&inspect, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&inspect, std::fs::Permissions::from_mode(0o755)).unwrap();
    let args_file = temp.path().join("args.txt");
    let capture = bin.join("gst-launch-1.0");
    std::fs::write(
        &capture,
        format!(
            "#!/bin/sh\necho \"$@\" > '{}'\nfor a in \"$@\"; do case \"$a\" in location=*) out=\"${{a#location=}}\";; esac; done\nprintf 'JPEGDATA' > \"$out\"\n",
            args_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&capture, std::fs::Permissions::from_mode(0o755)).unwrap();

    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new());
    let cameras = backend.discover_cameras().unwrap();
    let back = cameras
        .iter()
        .find(|camera| camera.name == "Back Camera (imx376)")
        .unwrap();
    let front = cameras
        .iter()
        .find(|camera| camera.name == "Front Camera (imx371)")
        .unwrap();

    // Default 1280x720 on a 270-deg CCW portrait sensor -> 360x640 compact preview, 720x1280 photo; crop+lanczos before flip.
    // `api.libcamera.rotation` is CCW correction degrees: 270° CCW -> clockwise, 90° CCW -> counterclockwise.
    let preview = backend
        .preview_frame(
            back,
            CameraResolution {
                width: 1280,
                height: 720,
            },
            10,
            CameraFlashMode::Off,
        )
        .unwrap();
    assert_eq!((preview.width, preview.height), (360, 640));
    let preview_args = std::fs::read_to_string(&args_file).unwrap();
    let crop_pos = preview_args
        .find("aspectratiocrop aspect-ratio=16/9")
        .expect(&preview_args);
    let scale_pos = preview_args
        .find("videoscale method=3 n-threads=2 ! video/x-raw,width=640,height=360")
        .expect(&preview_args);
    let flip_pos = preview_args
        .find("videoflip method=clockwise")
        .expect(&preview_args);
    assert!(
        crop_pos < scale_pos && scale_pos < flip_pos,
        "{preview_args}"
    );

    let photo = backend
        .capture_photo(
            front,
            CameraResolution {
                width: 1280,
                height: 720,
            },
            10,
            CameraFlashMode::Off,
            &temp.path().join("front-photo.jpg"),
        )
        .unwrap();
    assert_eq!((photo.width, photo.height), (720, 1280));
    let photo_args = std::fs::read_to_string(&args_file).unwrap();
    assert!(
        photo_args.contains("aspectratiocrop aspect-ratio=16/9 ! videoscale method=3 n-threads=2 ! video/x-raw,width=1280,height=720 ! videoflip method=counterclockwise"),
        "{photo_args}"
    );

    // Digital zoom (>1.0x) on one-shot photos runs Lanczos once to remove Bayer grid, then fast bilinear (`method=1`) after videocrop.
    backend
        .capture_photo(
            front,
            CameraResolution {
                width: 1280,
                height: 720,
            },
            20,
            CameraFlashMode::Off,
            &temp.path().join("front-photo-2x.jpg"),
        )
        .unwrap();
    let zoom_args = std::fs::read_to_string(&args_file).unwrap();
    assert!(
        zoom_args.contains("videoscale method=3 n-threads=2 ! video/x-raw,width=1280,height=720 ! videocrop")
            && zoom_args.contains("videoscale method=1 n-threads=2 ! video/x-raw,width=1280,height=720 ! videoflip method=counterclockwise"),
        "{zoom_args}"
    );
}

#[test]
fn a_viewfinder_stream_that_stops_writing_frames_reports_stalled_and_stops() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-viewfinder-midstream-stall");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);
    let write_tool = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write_tool("gst-inspect-1.0", "exit 0");
    let log = temp.path().join("stall.log");
    // Emits exactly 8 valid JPEG frames (`LIBCAMERA_SETTLE_FRAMES`) to stdout so `settled_seq` reaches 1
    // once and never advances again, then hangs alive until interrupted.
    write_tool(
        "gst-launch-1.0",
        &format!(
            "PATH=\"$PATH:/usr/bin:/bin\"\nLOG='{}'\ntrap 'echo closed >> \"$LOG\"; exit 0' INT TERM\ni=0\nwhile [ \"$i\" -lt 8 ]; do\n  printf '\\377\\330\\377\\376\\000\\013frame%04d\\377\\331' \"$i\"\n  i=$((i+1))\ndone\nwhile :; do sleep 0.05; done",
            log.display()
        ),
    );
    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new())
    .with_viewfinder_idle(Duration::from_secs(10))
    .with_preview_timeout(Duration::from_millis(350));
    let camera = backend
        .discover_cameras()
        .unwrap()
        .into_iter()
        .find(|camera| camera.name == "Back Camera (imx376)")
        .unwrap();
    let res = CameraResolution {
        width: 640,
        height: 480,
    };

    // First frame arrives normally once auto exposure settles.
    let first = backend
        .preview_frame(&camera, res, 10, CameraFlashMode::Off)
        .unwrap();
    assert!(
        first.bytes.starts_with(b"\xff\xd8\xff\xfe\x00\x0bframe")
            && first.bytes.ends_with(b"\xff\xd9")
    );

    // Second request sees no new frame before preview_timeout -> reports stalled and closes the hung pipeline.
    let Err(err) = backend.preview_frame(&camera, res, 10, CameraFlashMode::Off) else {
        panic!("expected stall error on frozen viewfinder stream");
    };
    assert!(
        err.to_string().contains("did not respond"),
        "expected stall message, got: {err}"
    );
    let lines = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        lines.lines().any(|line| line == "closed"),
        "stalled viewfinder pipeline was not closed: {lines}"
    );
}

#[test]
fn viewfinder_teardown_finishes_before_photo_and_switching_to_pipewire_stops_stream() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-viewfinder-serialize-and-switch");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    // Give the front camera an unplain libcamera path so it uses PipeWire while the back camera uses libcamerasrc.
    let mut dump = oneplus6_pipewire_dump();
    for item in dump.as_array_mut().unwrap() {
        if item["info"]["props"]["node.nick"] == "imx371" {
            item["info"]["props"]["api.libcamera.path"] = json!("\\unplain_path");
        }
    }
    std::fs::write(temp.path().join("pw-dump.json"), dump.to_string()).unwrap();

    let bin = std::path::PathBuf::from(&tools);
    let write_tool = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write_tool("gst-inspect-1.0", "exit 0");
    let log = temp.path().join("events.log");
    // Slow SIGINT teardown (200 ms) proves teardown completes before a photo or PipeWire preview starts.
    write_tool(
        "gst-launch-1.0",
        &format!(
            "PATH=\"$PATH:/usr/bin:/bin\"\nLOG='{}'\nloc=''\nis_vf=0\nfor a in \"$@\"; do case \"$a\" in location=*) loc=\"${{a#location=}}\";; src::stream-role=view-finder) is_vf=1;; esac; done\nif [ \"$is_vf\" -eq 0 ]; then\n  echo shot >> \"$LOG\"\n  if [ -n \"$loc\" ]; then printf 'JPEG' > \"$loc\"; else i=0; while [ \"$i\" -lt 8 ]; do printf '\\377\\330\\377\\376\\000\\007photo\\377\\331'; i=$((i+1)); done; fi\n  exit 0\nfi\ntrap 'sleep 0.2; echo closed >> \"$LOG\"; exit 0' INT TERM\necho start >> \"$LOG\"\ni=0\nwhile :; do\n  printf '\\377\\330\\377\\376\\000\\013frame%04d\\377\\331' \"$i\"\n  i=$((i+1))\n  sleep 0.01\ndone",
            log.display()
        ),
    );
    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new())
    .with_viewfinder_idle(Duration::from_secs(10));
    let cameras = backend.discover_cameras().unwrap();
    let back = cameras
        .iter()
        .find(|camera| camera.name == "Back Camera (imx376)")
        .unwrap();
    let front = cameras
        .iter()
        .find(|camera| camera.name == "Front Camera (imx371)")
        .unwrap();
    let res = CameraResolution {
        width: 640,
        height: 480,
    };

    backend
        .preview_frame(back, res, 10, CameraFlashMode::Off)
        .unwrap();
    // Dedicated non-ZSL capture (1920x1080 > 640x480 viewfinder) must finish tearing down the
    // viewfinder pipeline before the photo capture process runs.
    backend
        .capture_photo(
            back,
            CameraResolution {
                width: 1920,
                height: 1080,
            },
            10,
            CameraFlashMode::Off,
            &temp.path().join("photo.jpg"),
        )
        .unwrap();
    // Restart back stream, then switch to PipeWire-only front camera: stream must close before PipeWire runs.
    backend
        .preview_frame(back, res, 10, CameraFlashMode::Off)
        .unwrap();
    backend
        .preview_frame(front, res, 10, CameraFlashMode::Off)
        .unwrap();

    let events: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        events,
        vec!["start", "closed", "shot", "start", "closed", "shot"],
        "viewfinder teardown must finish before photo or non-stream camera runs"
    );
}

#[test]
fn stop_gracefully_is_a_no_op_for_an_already_exited_child() {
    use super::camera_linux::stop_gracefully;
    let mut child = std::process::Command::new("sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    let _ = child.wait();
    // Must return immediately without signalling the reaped PID.
    stop_gracefully(&mut child);
}

#[tokio::test]
async fn preview_frame_is_rejected_when_viewfinder_is_closed_or_stopped() {
    let temp = TestTempDir::new("camera-preview-closed-reject");
    let (services, _save_dir) = test_services(&temp);

    // Closed before StartViewfinder: rejected without calling backend.preview_frame.
    let err = services
        .handle_camera_for_actor(CameraCommand::PreviewFrame {}, "ui")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("Camera viewfinder closed"),
        "{err}"
    );

    services
        .handle_camera_for_actor(
            CameraCommand::StartViewfinder {
                camera_id: None,
                lens: None,
            },
            "ui",
        )
        .await
        .unwrap();
    let CameraResult::Preview { .. } = services
        .handle_camera_for_actor(CameraCommand::PreviewFrame {}, "ui")
        .await
        .unwrap()
    else {
        panic!("expected Preview while viewfinder open");
    };

    services
        .handle_camera_for_actor(CameraCommand::StopViewfinder {}, "ui")
        .await
        .unwrap();
    let err = services
        .handle_camera_for_actor(CameraCommand::PreviewFrame {}, "ui")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("Camera viewfinder closed"),
        "{err}"
    );
}

/// The camera values the OnePlus 6 device pack declares in its manifest (test copy in `packages/device-interface/fixtures`).
fn reference_pack_quirks() -> super::camera_linux::CameraQuirks {
    let manifest = crate::device_interface::Manifest::parse(include_bytes!(
        "../../../../../packages/device-interface/fixtures/reference-phone.json"
    ))
    .expect("the OnePlus 6 manifest parses");
    let registry = crate::device_interface::DeviceRegistry::empty().with_manifest(manifest);
    let quirks = super::camera_linux::CameraQuirks::from_devices(&registry);
    assert!(!quirks.stall_prone_sensors.is_empty(), "{quirks:?}");
    quirks
}

#[test]
fn without_a_device_pack_no_sensor_is_left_out() {
    let nodes = parse_pipewire_camera_nodes(
        &oneplus6_pipewire_dump(),
        true,
        &super::camera_linux::CameraQuirks::default(),
    );
    assert_eq!(
        camera_names(&nodes),
        [
            "Back Camera 2 (imx519)",
            "Back Camera (imx376)",
            "Front Camera (imx371)"
        ]
    );
}

#[test]
fn imx519_exclusion_is_scoped_to_oneplus6_sdm845_path_only() {
    use super::camera_linux::parse_pipewire_camera_nodes;

    let mut dump = oneplus6_pipewire_dump();
    // Add a working Raspberry Pi IMX519 camera on a different libcamera device-tree path.
    dump.as_array_mut().unwrap().push(json!({
        "id": 90,
        "type": "PipeWire:Interface:Node",
        "info": { "props": {
            "api.libcamera.location": "back",
            "api.libcamera.path": "/base/soc/i2c0mux/i2c@1/imx519@1a",
            "api.libcamera.rotation": 0,
            "device.api": "libcamera",
            "media.class": "Video/Source",
            "media.role": "Camera",
            "node.nick": "imx519",
            "object.serial": 120
        } }
    }));

    let nodes = parse_pipewire_camera_nodes(&dump, false, &reference_pack_quirks());
    let ids: Vec<&str> = nodes.iter().map(|n| n.device.id.as_str()).collect();
    assert!(
        !ids.contains(&"/base/soc@0/cci@ac4a000/i2c-bus@0/camera@1a"),
        "OnePlus 6 sdm845 imx519 must stay excluded: {ids:?}"
    );
    assert!(
        ids.contains(&"/base/soc/i2c0mux/i2c@1/imx519@1a"),
        "non-OnePlus imx519 must be retained: {ids:?}"
    );
    assert!(
        ids.contains(&"/base/soc@0/cci@ac4a000/i2c-bus@1/camera@10"),
        "OnePlus 6 imx376 must remain available: {ids:?}"
    );
}

#[test]
fn expire_node_list_does_not_rejuvenate_stale_cache_past_fallback_deadline() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-expire-node-list");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    std::fs::write(temp.path().join("pipewire-0"), "").unwrap();

    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools.clone()),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new());

    // Populate the cache with a successful pw-dump.
    assert!(!backend.discover_cameras().unwrap().is_empty());

    // Make pw-dump fail so discovery depends on the 120 s fallback window.
    let pw_dump = std::path::PathBuf::from(&tools).join("pw-dump");
    std::fs::write(&pw_dump, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&pw_dump, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Age the cache past NODE_LIST_FALLBACK (600 s), then call expire_node_list():
    // it must NOT move the timestamp forward back to 300 s.
    backend.age_node_list(Duration::from_secs(610));
    backend.expire_node_list();
    let err = backend.discover_cameras().unwrap_err();
    assert!(
        err.to_string().contains("camera service is busy"),
        "expired fallback cache must not be rejuvenated by expire_node_list(): {err}"
    );
}

#[tokio::test]
async fn viewfinder_idle_watchdog_clears_in_use_and_notifies_panel_without_stop_viewfinder() {
    let temp = TestTempDir::new("camera-viewfinder-idle-indicator");
    let save_dir = temp.path().join("Pictures/Camera");
    let env = super::DeviceEnvironment {
        settings_dir: temp.path().join("settings"),
        system_bus: super::BusAddress::At("unix:path=/nonexistent".into()),
        session_bus: super::BusAddress::At("unix:path=/nonexistent".into()),
        session_programs: Vec::new(),
        backlight_dir: temp.path().join("backlight"),
        drm_dir: temp.path().join("no-display-output"),
        input_class_dir: temp.path().join("no-input-class"),
        input_dir: temp.path().join("no-input"),
        power_supply_dir: temp.path().join("no-power-supply"),
        runtime_dir: Some(temp.path().join("runtime")),
        tool_path: None,
        rfkill: temp.path().join("rfkill"),
        rfkill_dir: temp.path().join("rfkill_dir"),
        modem_guard_state: temp.path().join("no-modem-guard"),
        lock_state_path: temp.path().join("device-lock.json"),
        devices: Default::default(),
        ringer_volume_path: Some(temp.path().join("call-volume.json")),
        battery_mode_path: None,
        waits: super::DeviceWaits::default(),
    };
    let services =
        DeviceServices::with_mock_camera_idle_timeout(env, save_dir, Duration::from_millis(120));
    let mut watch = services.follow(super::Followed::Area(DeviceArea::Camera));

    let CameraResult::State { state } = services
        .handle_camera_for_actor(
            CameraCommand::StartViewfinder {
                camera_id: None,
                lens: None,
            },
            "ui",
        )
        .await
        .unwrap()
    else {
        panic!("expected State");
    };
    assert!(state.active.in_use);
    assert!(state.active.viewfinder_open);
    tokio::time::timeout(Duration::from_secs(1), watch.changed())
        .await
        .expect("panel notified on start");

    // Simulate closing the Camera tab where pagehide drops StopViewfinder: after the idle timeout
    // elapses with no PreviewFrame, the watchdog clears in_use and notifies the camera panel watch.
    tokio::time::timeout(Duration::from_secs(2), watch.changed())
        .await
        .expect("panel notified when idle watchdog cleared in_use");

    let CameraResult::State { state } = services
        .handle_camera_for_actor(CameraCommand::Status {}, "ui")
        .await
        .unwrap()
    else {
        panic!("expected State");
    };
    assert!(
        !state.active.in_use && !state.active.viewfinder_open,
        "idle watchdog must clear in_use and viewfinder_open: {:?}",
        state.active
    );
    assert_eq!(state.active.active_camera_id, None);
    assert_eq!(state.active.actor, None);
}

#[tokio::test]
async fn slow_failing_preview_frame_refreshes_activity_and_keeps_viewfinder_open() {
    use super::camera::{CameraBackend, CameraController, CaptureOutput};
    use super::panel::Panels;
    use std::sync::Arc;

    struct SlowFailingPreviewBackend {
        delay: Duration,
    }

    impl CameraBackend for SlowFailingPreviewBackend {
        fn service_name(&self) -> &'static str {
            "Test"
        }
        fn discover_cameras(
            &self,
        ) -> Result<Vec<crate::local::CameraDevice>, crate::error::DaemonError> {
            Ok(vec![crate::local::CameraDevice {
                id: "test-back".into(),
                name: "Test Back".into(),
                facing: CameraFacing::Back,
                resolutions: vec![CameraResolution {
                    width: 640,
                    height: 480,
                }],
                has_flash: false,
                min_zoom_tenths: 10,
                max_zoom_tenths: 20,
                rotation_degrees: 0,
            }])
        }
        fn set_torch(&self, _enabled: bool) -> Result<(), crate::error::DaemonError> {
            Ok(())
        }
        fn preview_frame(
            &self,
            _camera: &crate::local::CameraDevice,
            _resolution: CameraResolution,
            _zoom_tenths: u16,
            _flash: CameraFlashMode,
        ) -> Result<CaptureOutput, crate::error::DaemonError> {
            std::thread::sleep(self.delay);
            Err(crate::error::DaemonError::MachineRequest {
                code: "camera_capture_failed".into(),
                message: "The back camera did not respond.".into(),
            })
        }
        fn capture_photo(
            &self,
            _camera: &crate::local::CameraDevice,
            _resolution: CameraResolution,
            _zoom_tenths: u16,
            _flash: CameraFlashMode,
            _output_path: &Path,
        ) -> Result<CaptureOutput, crate::error::DaemonError> {
            unreachable!()
        }
        fn capture_video(
            &self,
            _camera: &crate::local::CameraDevice,
            _resolution: CameraResolution,
            _zoom_tenths: u16,
            _flash: CameraFlashMode,
            _duration_seconds: u8,
            _output_path: &Path,
        ) -> Result<CaptureOutput, crate::error::DaemonError> {
            unreachable!()
        }
    }

    let temp = TestTempDir::new("camera-slow-failing-preview");
    let controller = Arc::new(
        CameraController::with_backend(
            Arc::new(SlowFailingPreviewBackend {
                delay: Duration::from_millis(220),
            }),
            temp.path().join("camera.json"),
            temp.path().join("Pictures/Camera"),
        )
        .with_viewfinder_idle_timeout(Duration::from_millis(120)),
    );
    let panels = Panels::new();

    controller
        .run(
            CameraCommand::StartViewfinder {
                camera_id: None,
                lens: None,
            },
            "ui",
            &panels,
        )
        .await
        .unwrap();

    // Failing preview lasts longer than idle_timeout (220 ms > 120 ms), so the watchdog wakes
    // while preview holds capture_lock. Unconditional refresh must keep viewfinder_open true.
    let err = controller
        .run(CameraCommand::PreviewFrame {}, "ui", &panels)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("did not respond"), "{err}");

    // Yield briefly so the woken watchdog acquires capture_lock and re-checks activity.
    tokio::time::sleep(Duration::from_millis(25)).await;
    let CameraResult::State { state } = controller
        .run(CameraCommand::Status {}, "ui", &panels)
        .await
        .unwrap()
    else {
        panic!("expected State");
    };
    assert!(
        state.active.viewfinder_open && state.active.in_use,
        "slow failing preview must not let watchdog close the viewfinder immediately: {:?}",
        state.active
    );

    // After another idle period with no polls, the watchdog still cleans up.
    tokio::time::sleep(Duration::from_millis(220)).await;
    let CameraResult::State { state } = controller
        .run(CameraCommand::Status {}, "ui", &panels)
        .await
        .unwrap()
    else {
        panic!("expected State");
    };
    assert!(
        !state.active.viewfinder_open && !state.active.in_use,
        "watchdog must still close viewfinder after subsequent idle period: {:?}",
        state.active
    );
}

#[tokio::test]
async fn preview_frame_only_returns_frame_and_rejects_when_viewfinder_closed() {
    let temp = TestTempDir::new("camera-preview-frame-only");
    let (services, _save_dir) = test_services(&temp);

    let err = services.preview_camera_frame_only().await.unwrap_err();
    assert!(
        err.to_string().contains("Camera viewfinder closed"),
        "{err}"
    );

    let CameraResult::State { state } = services
        .handle_camera_for_actor(
            CameraCommand::StartViewfinder {
                camera_id: None,
                lens: Some(CameraFacing::Back),
            },
            "ui",
        )
        .await
        .unwrap()
    else {
        panic!("expected State");
    };

    let frame = services.preview_camera_frame_only().await.unwrap();
    assert_eq!(frame.camera_id, "back-main");
    assert_eq!(frame.revision, state.revision);
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&frame.data_base64)
        .unwrap();
    assert!(decoded.starts_with(b"\x89PNG\r\n\x1a\n"));

    services
        .handle_camera_for_actor(CameraCommand::StopViewfinder {}, "ui")
        .await
        .unwrap();
    let err = services.preview_camera_frame_only().await.unwrap_err();
    assert!(
        err.to_string().contains("Camera viewfinder closed"),
        "{err}"
    );
}

#[test]
fn stream_preview_uses_leaky_queue_multithreaded_scale_and_stdout_fdsink() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-stream-fdsink-args");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);
    let write_tool = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write_tool("gst-inspect-1.0", "exit 0");
    let args_file = temp.path().join("stream-args.txt");
    write_tool(
        "gst-launch-1.0",
        &format!(
            "PATH=\"$PATH:/usr/bin:/bin\"\necho \"$@\" > '{}'\ntrap 'exit 0' INT TERM\ni=0\nwhile :; do\n  printf '\\377\\330\\377\\376\\000\\013frame%04d\\377\\331' \"$i\"\n  i=$((i+1))\n  sleep 0.01\ndone",
            args_file.display()
        ),
    );
    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new())
    .with_viewfinder_idle(Duration::from_secs(10));
    let cameras = backend.discover_cameras().unwrap();
    let back = cameras
        .iter()
        .find(|camera| camera.name == "Back Camera (imx376)")
        .unwrap();
    let front = cameras
        .iter()
        .find(|camera| camera.name == "Front Camera (imx371)")
        .unwrap();

    let out = backend
        .preview_frame(
            back,
            CameraResolution {
                width: 1280,
                height: 720,
            },
            10,
            CameraFlashMode::Off,
        )
        .unwrap();
    backend.stop_preview();
    assert_eq!((out.width, out.height), (360, 640));
    assert!(out.bytes.starts_with(b"\xff\xd8") && out.bytes.ends_with(b"\xff\xd9"));

    let args = std::fs::read_to_string(&args_file).unwrap();
    assert!(
        args.contains("libcamerasrc camera-name=/base/soc@0/cci@ac4a000/i2c-bus@1/camera@10 src::stream-role=view-finder"),
        "libcamerasrc viewfinder must request stream-role=view-finder: {args}"
    );
    assert!(
        args.contains("capsfilter caps=video/x-raw ! identity"),
        "the viewfinder source capsfilter must be one plain structure (row 1361): {args}"
    );
    // Row 1361: a multi-structure source caps list made libcamerasrc caps negotiation take ~3 s on big cores
    // and > 10 s on the pinned little cores (OnePlus 6 front imx371 never delivered a frame).
    assert!(
        !args.contains(";video/x-raw") && !args.contains("format={"),
        "viewfinder source caps must not list alternative structures or format sets: {args}"
    );
    assert!(
        args.contains(
            "videorate drop-only=true max-rate=15 ! queue max-size-buffers=2 leaky=downstream"
        ),
        "{args}"
    );
    assert!(
        args.contains("videoscale method=1 n-threads=2 ! video/x-raw,width=640,height=360 ! videoconvert n-threads=1 ! videoflip method=clockwise ! jpegenc quality=72 ! fdsink fd=1 sync=false"),
        "{args}"
    );
    assert!(
        !args.contains("tee"),
        "viewfinder must not run dual tee branches: {args}"
    );
    assert!(
        !args.contains("funnel"),
        "viewfinder must not run funnel: {args}"
    );
    assert!(
        !args.contains("method=3"),
        "viewfinder must not use Lanczos method=3: {args}"
    );
    assert!(
        !args.contains("multifilesink"),
        "stream_preview must not write frames to disk: {args}"
    );

    // Front camera (imx371, 90° CCW) rotates counterclockwise so the live selfie preview is upright.
    let front_out = backend
        .preview_frame(
            front,
            CameraResolution {
                width: 1280,
                height: 720,
            },
            10,
            CameraFlashMode::Off,
        )
        .unwrap();
    backend.stop_preview();
    assert_eq!((front_out.width, front_out.height), (360, 640));
    let front_args = std::fs::read_to_string(&args_file).unwrap();
    assert!(
        front_args.contains("videoflip method=counterclockwise"),
        "{front_args}"
    );
}

#[tokio::test]
async fn read_media_preview_transcodes_oversized_jpeg_under_512kib_limit_and_caches() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-media-preview-transcode");
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let runs = temp.path().join("gst-runs.log");
    let args_log = temp.path().join("gst-args.txt");
    let gst = bin.join("gst-launch-1.0");
    std::fs::write(
        &gst,
        format!(
            "#!/bin/sh\nPATH=\"$PATH:/usr/bin:/bin\"\necho run >> '{}'\necho \"$@\" > '{}'\n/bin/cat >/dev/null\nprintf '\\377\\330\\377\\376\\000\\007thumb\\377\\331'\n",
            runs.display(),
            args_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gst, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut env = DeviceEnvironment::without_buses(temp.path());
    env.tool_path = Some(bin.into_os_string());
    let save_dir = temp.path().join("Pictures").join("Camera");
    std::fs::create_dir_all(&save_dir).unwrap();
    let services = DeviceServices::with_mock_camera(env, save_dir.clone());

    // Build a 460 KB valid-SOF0 720x1280 JPEG (> 512 KiB once base64-encoded, like failing OnePlus 6 photos).
    let mut big_jpg = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08];
    big_jpg.extend_from_slice(&1280u16.to_be_bytes());
    big_jpg.extend_from_slice(&720u16.to_be_bytes());
    big_jpg.extend_from_slice(&[0x01, 0x01, 0x11, 0x00, 0xFF, 0xDA, 0x00, 0x02]);
    big_jpg.resize(460_000 - 2, 0x42);
    big_jpg.extend_from_slice(&[0xFF, 0xD9]);
    let photo_path = save_dir.join("IMG_oversized.jpg");
    std::fs::write(&photo_path, &big_jpg).unwrap();

    let CameraResult::Media { item, data_base64 } = services
        .read_camera_media_preview(&photo_path.display().to_string(), Some(360))
        .await
        .unwrap()
    else {
        panic!("expected Media");
    };
    assert_eq!(item.name, "IMG_oversized.jpg");
    assert_eq!(item.size_bytes, 460_000);
    assert!(
        data_base64.len() < 512 * 1024,
        "preview must stay safely under app_catalog MAX_CALL_BYTES: {}",
        data_base64.len()
    );
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&data_base64)
        .unwrap();
    assert!(decoded.starts_with(b"\xff\xd8") && decoded.ends_with(b"\xff\xd9"));

    let args = std::fs::read_to_string(&args_log).unwrap();
    assert!(
        args.contains("fdsrc fd=0 ! jpegparse ! jpegdec ! videoconvert n-threads=2 ! videoscale method=1 n-threads=2 ! video/x-raw,width=202,height=360 ! jpegenc quality=75 ! fdsink fd=1"),
        "{args}"
    );

    // Second call for same (path, mtime, size, max_dim) hits the in-memory cache without re-running gst-launch.
    let _ = services
        .read_camera_media_preview(&photo_path.display().to_string(), Some(360))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&runs).unwrap().lines().count(),
        1,
        "second thumbnail read must hit preview_cache"
    );

    // Deleting the photo evicts the cache and subsequent reads return not found.
    services
        .handle_camera_for_actor(
            CameraCommand::DeleteMedia {
                path: photo_path.display().to_string(),
            },
            "ui",
        )
        .await
        .unwrap();
    assert!(services
        .read_camera_media_preview(&photo_path.display().to_string(), Some(360))
        .await
        .is_err());
}

#[tokio::test]
async fn read_media_preview_fast_paths_small_images_and_confines_paths() {
    let temp = TestTempDir::new("camera-media-preview-fastpath");
    let (services, save_dir) = test_services(&temp);
    std::fs::create_dir_all(&save_dir).unwrap();

    // Small 640x480 JPEG under budget with max_dim=1280 returns raw bytes with zero subprocesses.
    let mut small_jpg = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08];
    small_jpg.extend_from_slice(&480u16.to_be_bytes());
    small_jpg.extend_from_slice(&640u16.to_be_bytes());
    small_jpg.extend_from_slice(&[0x01, 0x01, 0x11, 0x00, 0xFF, 0xD9]);
    let photo_path = save_dir.join("IMG_small.jpg");
    std::fs::write(&photo_path, &small_jpg).unwrap();

    let CameraResult::Media { data_base64, .. } = services
        .read_camera_media_preview(&photo_path.display().to_string(), Some(1280))
        .await
        .unwrap()
    else {
        panic!("expected Media");
    };
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&data_base64)
        .unwrap();
    assert_eq!(decoded, small_jpg);

    // Path traversal outside save_dir is still rejected.
    let outside = temp.path().join("outside.jpg");
    std::fs::write(&outside, &small_jpg).unwrap();
    let err = services
        .read_camera_media_preview(&outside.display().to_string(), Some(360))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Camera folder"), "{err}");
}

#[test]
fn viewfinder_fast_path_skips_pw_dump_while_streaming_and_delivers_ready_frame() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-vf-fast-path");
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let dump = temp.path().join("pw-dump.json");
    std::fs::write(&dump, oneplus6_pipewire_dump().to_string()).unwrap();
    let pw_runs = temp.path().join("pw-runs.log");
    let write_tool = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write_tool(
        "pw-dump",
        &format!(
            "echo run >> '{}'\n/bin/cat '{}'",
            pw_runs.display(),
            dump.display()
        ),
    );
    write_tool("gst-inspect-1.0", "exit 0");
    write_tool(
        "gst-launch-1.0",
        "PATH=\"$PATH:/usr/bin:/bin\"\ntrap 'exit 0' INT TERM\ni=0\nwhile :; do\n  printf '\\377\\330\\377\\376\\000\\013frame%04d\\377\\331' \"$i\"\n  i=$((i+1))\n  sleep 0.01\ndone",
    );

    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(bin.into_os_string()),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new())
    .with_viewfinder_idle(Duration::from_secs(10));

    let back = backend
        .discover_cameras()
        .unwrap()
        .into_iter()
        .find(|c| c.name == "Back Camera (imx376)")
        .unwrap();
    let res = CameraResolution {
        width: 1280,
        height: 720,
    };

    // Start the persistent stream and receive the first settled compact preview frame.
    let first = backend
        .preview_frame(&back, res, 10, CameraFlashMode::Off)
        .unwrap();
    assert_eq!((first.width, first.height), (360, 640));

    // Age node list past NODE_LIST_TTL (300 s): while streaming, cached_cameras() and discover_cameras()
    // must NOT re-run pw-dump and disturb PipeWire.
    backend.age_node_list(Duration::from_secs(360));
    assert!(backend.cached_cameras().is_some());
    assert_eq!(backend.discover_cameras().unwrap().len(), 2);
    let pw_count = std::fs::read_to_string(&pw_runs).unwrap().lines().count();
    assert_eq!(
        pw_count, 1,
        "live viewfinder stream must not invoke pw-dump after TTL expiry (ran {pw_count} times)"
    );

    // Wait briefly for the reader thread to buffer the next JPEG, then verify zero-blocking fast path.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut ready = None;
    while std::time::Instant::now() < deadline {
        if let Some(frame) = backend.try_ready_preview_frame(&back, res, 10, CameraFlashMode::Off) {
            ready = Some(frame);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ready = ready.expect("try_ready_preview_frame must deliver buffered settled frame");
    assert_eq!((ready.width, ready.height), (360, 640));
    assert!(ready.bytes.starts_with(b"\xff\xd8") && ready.bytes.ends_with(b"\xff\xd9"));

    backend.stop_preview();
}

#[tokio::test]
async fn start_viewfinder_and_capture_photo_prewarm_stream_and_encode_quality_85() {
    use super::camera::CameraController;
    use super::camera_linux::LinuxCameraBackend;
    use super::panel::Panels;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    let temp = TestTempDir::new("camera-prewarm-and-q85");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);
    let write_tool = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write_tool("gst-inspect-1.0", "exit 0");
    let log = temp.path().join("events.log");
    let photo_args = temp.path().join("photo-args.txt");
    // Emit both 360x640 SOF0 preview JPEGs (0x0280 x 0x0168) and 720x1280 SOF0 ZSL JPEGs (0x0500 x 0x02d0)
    // to exercise the dual-branch tee+funnel demuxer on stdout.
    write_tool(
        "gst-launch-1.0",
        &format!(
            "PATH=\"$PATH:/usr/bin:/bin\"\n\
             LOG='{}'\n\
             PARGS='{}'\n\
             loc=''\n\
             is_vf=0\n\
             for a in \"$@\"; do case \"$a\" in location=*) loc=\"${{a#location=}}\";; src::stream-role=view-finder) is_vf=1;; esac; done\n\
             if [ \"$is_vf\" -eq 0 ]; then\n\
               echo \"$@\" > \"$PARGS\"\n\
               echo photo >> \"$LOG\"\n\
               if [ -n \"$loc\" ]; then printf '\\377\\330\\377\\376\\000\\007photo\\377\\331' > \"$loc\"; else i=0; while [ \"$i\" -lt 8 ]; do printf '\\377\\330\\377\\376\\000\\007photo\\377\\331'; i=$((i+1)); done; fi\n\
               exit 0\n\
             fi\n\
             trap 'echo closed >> \"$LOG\"; exit 0' INT TERM\n\
             echo start >> \"$LOG\"\n\
             i=0\n\
             while :; do\n\
               printf '\\377\\330\\377\\300\\000\\013\\010\\002\\200\\001\\150\\001\\001\\021\\000\\377\\376\\000\\013prev_%04d\\377\\331' \"$i\"\n\
               if [ $((i % 3)) -eq 0 ]; then\n\
                 printf '\\377\\330\\377\\300\\000\\013\\010\\005\\000\\002\\320\\001\\001\\021\\000\\377\\376\\000\\013zsl__%04d\\377\\331' \"$i\"\n\
               fi\n\
               i=$((i+1))\n\
               sleep 0.01\n\
             done",
            log.display(),
            photo_args.display()
        ),
    );

    let backend = Arc::new(
        LinuxCameraBackend::new(
            Some(temp.path().to_path_buf()),
            Some(tools),
            Duration::from_secs(10),
        )
        .with_quirks(reference_pack_quirks())
        .with_flash_leds(Vec::new())
        .with_viewfinder_idle(Duration::from_secs(10)),
    );
    let controller = Arc::new(CameraController::with_backend(
        backend,
        temp.path().join("camera.json"),
        temp.path().join("Pictures/Camera"),
    ));
    let panels = Panels::new();

    let count_event = |what: &str| {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == what)
            .count()
    };

    // Configure preview-matching 640x480 before pre-warming so StartViewfinder warms the matching ZSL stream.
    controller
        .run(
            CameraCommand::SetSettings {
                camera_id: None,
                lens: None,
                mode: None,
                resolution: Some(CameraResolution {
                    width: 640,
                    height: 480,
                }),
                flash: None,
                timer_seconds: None,
                zoom_tenths: None,
            },
            "ui",
            &panels,
        )
        .await
        .unwrap();

    // StartViewfinder pre-warms the stream immediately before the first PreviewFrame arrives.
    controller
        .run(
            CameraCommand::StartViewfinder {
                camera_id: None,
                lens: Some(CameraFacing::Back),
            },
            "ui",
            &panels,
        )
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while count_event("start") < 1 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        count_event("start"),
        1,
        "StartViewfinder must pre-warm stream"
    );

    // 1. Preview-resolution (640x480) Flash::Off CapturePhoto uses the Zero-Shutter-Lag fast path directly
    //    from the single lightweight viewfinder stream: ZERO teardown, ZERO second gst-launch-1.0 spawn!
    let CameraResult::Captured { item: zsl_one, .. } = controller
        .run(
            CameraCommand::CapturePhoto {
                camera_id: None,
                lens: None,
                resolution: Some(CameraResolution {
                    width: 640,
                    height: 480,
                }),
                flash: None,
                timer_seconds: Some(0),
                zoom_tenths: None,
            },
            "ui",
            &panels,
        )
        .await
        .unwrap()
    else {
        panic!("expected Captured");
    };
    assert_eq!((zsl_one.width, zsl_one.height), (480, 640));
    let zsl_one_bytes = std::fs::read(&zsl_one.path).unwrap();
    assert!(
        zsl_one_bytes.starts_with(b"\xff\xd8") && zsl_one_bytes.ends_with(b"\xff\xd9"),
        "ZSL photo must be a valid JPEG from the live viewfinder"
    );
    assert_eq!(
        count_event("photo"),
        0,
        "preview-sized Flash::Off capture must use ZSL without spawning a second gst-launch-1.0"
    );
    assert_eq!(
        count_event("closed"),
        0,
        "ZSL capture must keep the live viewfinder stream running without teardown"
    );
    assert_eq!(count_event("start"), 1);

    // Rapid-fire second ZSL capture must wait for a distinct newer frame (never duplicate the same frame).
    let CameraResult::Captured { item: zsl_two, .. } = controller
        .run(
            CameraCommand::CapturePhoto {
                camera_id: None,
                lens: None,
                resolution: Some(CameraResolution {
                    width: 640,
                    height: 480,
                }),
                flash: None,
                timer_seconds: Some(0),
                zoom_tenths: None,
            },
            "ui",
            &panels,
        )
        .await
        .unwrap()
    else {
        panic!("expected Captured");
    };
    let zsl_two_bytes = std::fs::read(&zsl_two.path).unwrap();
    assert_ne!(
        zsl_one_bytes, zsl_two_bytes,
        "rapid-fire ZSL captures must return distinct live frames"
    );
    assert_eq!(count_event("photo"), 0);
    assert_eq!(count_event("closed"), 0);

    // 2. Full-resolution (720p/1080p > compact preview) capture cleanly stops the lightweight preview
    //    and runs the dedicated quality=85 photo pipeline with eos-after=8, then pre-warms replacement preview.
    let CameraResult::Captured { item, .. } = controller
        .run(
            CameraCommand::CapturePhoto {
                camera_id: None,
                lens: None,
                resolution: Some(CameraResolution {
                    width: 1280,
                    height: 720,
                }),
                flash: None,
                timer_seconds: Some(0),
                zoom_tenths: None,
            },
            "ui",
            &panels,
        )
        .await
        .unwrap()
    else {
        panic!("expected Captured");
    };
    assert!(item.size_bytes > 0);
    assert_eq!((item.width, item.height), (720, 1280));
    let args = std::fs::read_to_string(&photo_args).unwrap();
    assert!(
        args.contains("jpegenc quality=85") && args.contains("eos-after=90"),
        "dedicated photo capture should encode at quality=85 with bounded brightness-settled stream: {args}"
    );
    let deadline2 = std::time::Instant::now() + Duration::from_secs(2);
    while count_event("start") < 2 && std::time::Instant::now() < deadline2 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        count_event("start"),
        2,
        "dedicated CapturePhoto while viewfinder_open must immediately pre-warm replacement stream"
    );
    assert_eq!(count_event("closed"), 1);

    controller
        .run(CameraCommand::StopViewfinder {}, "ui", &panels)
        .await
        .unwrap();
    assert_eq!(count_event("closed"), 2);
}

#[test]
fn warm_discovery_and_five_minute_node_list_ttl_avoid_cold_open_pw_dump() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-warm-discovery-5m-ttl");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);
    let pw_runs = temp.path().join("pw-runs.log");
    let inspect_runs = temp.path().join("inspect-runs.log");
    let orig_pw = std::fs::read_to_string(bin.join("pw-dump")).unwrap();
    std::fs::write(
        bin.join("pw-dump"),
        format!(
            "#!/bin/sh\necho run >> '{}'\n{}",
            pw_runs.display(),
            orig_pw.trim_start_matches("#!/bin/sh\n")
        ),
    )
    .unwrap();
    std::fs::set_permissions(bin.join("pw-dump"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        bin.join("gst-inspect-1.0"),
        format!(
            "#!/bin/sh\necho run >> '{}'\nexit 0\n",
            inspect_runs.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        bin.join("gst-inspect-1.0"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();

    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new());

    // Boot warm-up populates both gst-inspect-1.0 and pw-dump once.
    backend.warm_discovery();
    assert_eq!(
        std::fs::read_to_string(&pw_runs).unwrap().lines().count(),
        1
    );
    assert_eq!(
        std::fs::read_to_string(&inspect_runs)
            .unwrap()
            .lines()
            .count(),
        1
    );

    // Cold Camera open 4 minutes later (< 5 min TTL) hits cache with ZERO pw-dump / gst-inspect calls.
    backend.age_node_list(Duration::from_secs(240));
    assert_eq!(backend.discover_cameras().unwrap().len(), 2);
    assert_eq!(
        std::fs::read_to_string(&pw_runs).unwrap().lines().count(),
        1
    );
    assert_eq!(
        std::fs::read_to_string(&inspect_runs)
            .unwrap()
            .lines()
            .count(),
        1
    );

    // Past 5 min TTL (when idle), discover_cameras refreshes pw-dump cleanly.
    backend.age_node_list(Duration::from_secs(305));
    assert_eq!(backend.discover_cameras().unwrap().len(), 2);
    assert_eq!(
        std::fs::read_to_string(&pw_runs).unwrap().lines().count(),
        2
    );
}

#[tokio::test]
async fn disk_thumb_cache_survives_service_restart_and_evicts_on_delete() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-disk-thumb-cache");
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let runs = temp.path().join("gst-runs.log");
    let args_log = temp.path().join("gst-args.txt");
    let gst = bin.join("gst-launch-1.0");
    std::fs::write(
        &gst,
        format!(
            "#!/bin/sh\nPATH=\"$PATH:/usr/bin:/bin\"\necho run >> '{}'\necho \"$@\" > '{}'\n/bin/cat >/dev/null\nprintf '\\377\\330\\377\\376\\000\\007thumb\\377\\331'\n",
            runs.display(),
            args_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gst, std::fs::Permissions::from_mode(0o755)).unwrap();

    let save_dir = temp.path().join("Pictures").join("Camera");
    std::fs::create_dir_all(&save_dir).unwrap();
    let mut big_jpg = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08];
    big_jpg.extend_from_slice(&1280u16.to_be_bytes());
    big_jpg.extend_from_slice(&720u16.to_be_bytes());
    big_jpg.extend_from_slice(&[0x01, 0x01, 0x11, 0x00, 0xFF, 0xDA, 0x00, 0x02]);
    big_jpg.resize(460_000 - 2, 0x42);
    big_jpg.extend_from_slice(&[0xFF, 0xD9]);
    let photo_path = save_dir.join("IMG_restart_thumb.jpg");
    std::fs::write(&photo_path, &big_jpg).unwrap();

    let make_services = || {
        let mut env = DeviceEnvironment::without_buses(temp.path());
        env.tool_path = Some(bin.clone().into_os_string());
        DeviceServices::with_mock_camera(env, save_dir.clone())
    };

    // Instance 1: cold miss runs gst-launch-1.0 once with fast bilinear scaling and persists to .thumbs/.
    {
        let svc1 = make_services();
        let CameraResult::Media { data_base64, .. } = svc1
            .read_camera_media_preview(&photo_path.display().to_string(), Some(360))
            .await
            .unwrap()
        else {
            panic!("expected Media");
        };
        assert!(!data_base64.is_empty());
        let args = std::fs::read_to_string(&args_log).unwrap();
        assert!(
            args.contains("videoscale method=1 n-threads=2"),
            "thumbnail transcode should use fast multithreaded bilinear scaling: {args}"
        );
    }
    assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1);
    let thumb_dir = save_dir.join(".thumbs");
    assert_eq!(
        std::fs::read_dir(&thumb_dir).unwrap().count(),
        1,
        "persisted thumbnail file must exist in .thumbs/"
    );

    // Instance 2 (simulating kernel restart with empty RAM cache): hits .thumbs/ with ZERO gst-launch-1.0 runs!
    let svc2 = make_services();
    let CameraResult::Media { data_base64, .. } = svc2
        .read_camera_media_preview(&photo_path.display().to_string(), Some(360))
        .await
        .unwrap()
    else {
        panic!("expected Media");
    };
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&data_base64)
        .unwrap();
    assert!(decoded.starts_with(b"\xff\xd8") && decoded.ends_with(b"\xff\xd9"));
    assert_eq!(
        std::fs::read_to_string(&runs).unwrap().lines().count(),
        1,
        "restarted service must hit persistent .thumbs/ cache without spawning gst-launch-1.0"
    );

    // Gallery scan must never expose .thumbs/ contents.
    let CameraResult::Gallery { items, .. } = svc2
        .handle_camera_for_actor(CameraCommand::Gallery { limit: None }, "ui")
        .await
        .unwrap()
    else {
        panic!("expected Gallery");
    };
    assert_eq!(items.len(), 1);

    // DeleteMedia must evict the persisted thumbnail from .thumbs/.
    svc2.handle_camera_for_actor(
        CameraCommand::DeleteMedia {
            path: photo_path.display().to_string(),
        },
        "ui",
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_dir(&thumb_dir).unwrap().count(),
        0,
        "DeleteMedia must remove matching .thumbs/ entries"
    );
}

#[test]
fn non_libcamerasrc_oversized_preview_is_bounded_under_app_call_limit() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use super::camera_media::MAX_APP_MEDIA_RAW_BYTES;
    use base64::Engine as _;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-non-libcamera-bounded-preview");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);

    // Stub gst-inspect-1.0 to fail so preview_frame takes the PipeWire/V4L2 run_gstreamer_photo branch.
    let inspect = bin.join("gst-inspect-1.0");
    std::fs::write(&inspect, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&inspect, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Prepare an oversized >420 KiB JPEG (base64 >560 KiB, breaching 512 KiB app_catalog::MAX_CALL_BYTES)
    // and a compact 360x640 JPEG for the bound_jpeg_bytes transcode path.
    let mut big_jpg = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08];
    big_jpg.extend_from_slice(&1280u16.to_be_bytes()); // height
    big_jpg.extend_from_slice(&720u16.to_be_bytes()); // width
    big_jpg.extend_from_slice(&[0x01, 0x01, 0x11, 0x00, 0xFF, 0xDA]);
    big_jpg.resize(420 * 1024, 0x55);
    big_jpg.extend_from_slice(&[0xFF, 0xD9]);
    let big_path = temp.path().join("oversized.jpg");
    std::fs::write(&big_path, &big_jpg).unwrap();

    let mut small_jpg = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08];
    small_jpg.extend_from_slice(&640u16.to_be_bytes()); // height
    small_jpg.extend_from_slice(&360u16.to_be_bytes()); // width
    small_jpg.extend_from_slice(&[0x01, 0x01, 0x11, 0x00, 0xFF, 0xDA, 0x11, 0x22, 0xFF, 0xD9]);
    let small_path = temp.path().join("bounded.jpg");
    std::fs::write(&small_path, &small_jpg).unwrap();

    let transcode_log = temp.path().join("transcode-args.txt");
    let gst = std::path::PathBuf::from(&tools).join("gst-launch-1.0");
    std::fs::write(
        &gst,
        format!(
            "#!/bin/sh\n\
             PATH=\"$PATH:/usr/bin:/bin\"\n\
             loc=''\n\
             for a in \"$@\"; do case \"$a\" in location=*) loc=\"${{a#location=}}\";; esac; done\n\
             if [ -n \"$loc\" ]; then\n\
               cp '{}' \"$loc\"\n\
               exit 0\n\
             fi\n\
             echo \"$@\" >> '{}'\n\
             cat '{}'\n",
            big_path.display(),
            transcode_log.display(),
            small_path.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gst, std::fs::Permissions::from_mode(0o755)).unwrap();

    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new());
    let back = backend
        .discover_cameras()
        .unwrap()
        .into_iter()
        .find(|camera| camera.name == "Back Camera (imx376)")
        .unwrap();

    let preview = backend
        .preview_frame(
            &back,
            CameraResolution {
                width: 1280,
                height: 720,
            },
            10,
            CameraFlashMode::Off,
        )
        .unwrap();

    assert!(
        preview.bytes.len() <= MAX_APP_MEDIA_RAW_BYTES,
        "non-libcamerasrc preview must be bounded under MAX_APP_MEDIA_RAW_BYTES, got {} bytes",
        preview.bytes.len()
    );
    assert_eq!(preview.size_bytes, preview.bytes.len() as u64);
    assert_eq!((preview.width, preview.height), (360, 640));

    let encoded_payload = serde_json::json!({
        "mime_type": preview.mime_type,
        "width": preview.width,
        "height": preview.height,
        "size_bytes": preview.size_bytes,
        "data_base64": base64::engine::general_purpose::STANDARD.encode(preview.bytes.as_ref()),
    })
    .to_string();
    assert!(
        encoded_payload.len() < 512 * 1024,
        "App preview JSON payload must stay under 512 KiB MAX_CALL_BYTES, got {} bytes",
        encoded_payload.len()
    );
    let log = std::fs::read_to_string(&transcode_log).unwrap();
    assert!(
        log.contains("jpegdec") && log.contains("width=360,height=640"),
        "expected bound_jpeg_bytes transcode on oversized non-libcamerasrc preview: {log}"
    );
}

#[test]
fn single_stream_viewfinder_caps_size_fps_single_scaler_and_threads_without_transcode() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use super::camera_media::jpeg_dimensions;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-single-stream-thermal-guard");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);
    let inspect = bin.join("gst-inspect-1.0");
    std::fs::write(&inspect, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&inspect, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut prev_jpg = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08];
    prev_jpg.extend_from_slice(&640u16.to_be_bytes());
    prev_jpg.extend_from_slice(&360u16.to_be_bytes());
    prev_jpg.extend_from_slice(&[
        0x01, 0x01, 0x11, 0x00, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0x11,
        0x22, 0xFF, 0xD9,
    ]);
    let prev_path = temp.path().join("prev-360x640.jpg");
    std::fs::write(&prev_path, &prev_jpg).unwrap();

    let args_log = temp.path().join("gst-args.log");
    let events_log = temp.path().join("gst-events.log");
    let gst = bin.join("gst-launch-1.0");
    std::fs::write(
        &gst,
        format!(
            "#!/bin/sh\n\
             PATH=\"$PATH:/usr/bin:/bin\"\n\
             LOG='{}'\n\
             ARGS='{}'\n\
             echo \"$@\" > \"$ARGS\"\n\
             loc=''\n\
             is_vf=0\n\
             for a in \"$@\"; do\n\
               if [ \"$a\" = \"jpegdec\" ]; then echo transcode >> \"$LOG\"; exit 1; fi\n\
               case \"$a\" in location=*) loc=\"${{a#location=}}\";; src::stream-role=view-finder) is_vf=1;; esac\n\
             done\n\
             if [ \"$is_vf\" -eq 0 ]; then\n\
               echo dedicated_photo >> \"$LOG\"\n\
               if [ -n \"$loc\" ]; then cat '{}' > \"$loc\"; else i=0; while [ \"$i\" -lt 8 ]; do cat '{}'; i=$((i+1)); done; fi\n\
               exit 0\n\
             fi\n\
             echo stream_start >> \"$LOG\"\n\
             trap 'exit 0' INT TERM\n\
             while :; do\n\
               cat '{}'\n\
               sleep 0.01\n\
             done\n",
            events_log.display(),
            args_log.display(),
            prev_path.display(),
            prev_path.display(),
            prev_path.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gst, std::fs::Permissions::from_mode(0o755)).unwrap();

    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new())
    .with_viewfinder_idle(Duration::from_secs(10));
    let back = backend
        .discover_cameras()
        .unwrap()
        .into_iter()
        .find(|camera| camera.name == "Back Camera (imx376)")
        .unwrap();
    let res = CameraResolution {
        width: 1280,
        height: 720,
    };

    let assert_thermal_pipeline = |args: &str, expected_src_w: u32, expected_src_h: u32| {
        let role_pos = args
            .find("src::stream-role=view-finder")
            .unwrap_or_else(|| panic!("missing libcamerasrc view-finder role in: {args}"));
        let caps_pos = args
            .find("capsfilter caps=video/x-raw !")
            .unwrap_or_else(|| panic!("missing plain viewfinder source capsfilter in: {args}"));
        assert!(
            !args.contains(";video/x-raw") && !args.contains("format={"),
            "viewfinder source caps must stay one plain structure (row 1361): {args}"
        );
        let rate_pos = args
            .find("videorate drop-only=true max-rate=15")
            .unwrap_or_else(|| panic!("missing 15 fps upstream videorate cap in: {args}"));
        let scale_pos = args
            .find("videoscale")
            .unwrap_or_else(|| panic!("missing videoscale in: {args}"));
        let conv_pos = args
            .find("videoconvert")
            .unwrap_or_else(|| panic!("missing videoconvert in: {args}"));
        assert!(
            role_pos < caps_pos
                && caps_pos < rate_pos
                && rate_pos < scale_pos
                && scale_pos < conv_pos,
            "view-finder role + source caps + videorate + videoscale must precede videoconvert: {args}"
        );
        let size_pos = args
            .find(&format!(
                "video/x-raw,width={expected_src_w},height={expected_src_h}"
            ))
            .unwrap_or_else(|| panic!("missing post-scale preview size caps in: {args}"));
        assert!(
            scale_pos < size_pos && size_pos < conv_pos,
            "the preview size must be set by videoscale before videoconvert: {args}"
        );
        assert_eq!(
            args.matches("videoscale").count(),
            1,
            "viewfinder must use exactly one videoscale stage: {args}"
        );
        assert_eq!(
            args.matches("videoflip").count(),
            1,
            "viewfinder must use exactly one videoflip stage: {args}"
        );
        assert_eq!(
            args.matches("jpegenc").count(),
            1,
            "viewfinder must use exactly one jpegenc stage: {args}"
        );
        assert!(
            !args.contains("method=3"),
            "viewfinder must not use Lanczos method=3: {args}"
        );
        assert!(
            !args.contains("tee") && !args.contains("funnel"),
            "viewfinder must not run dual tee/funnel branches: {args}"
        );
        let mut total_threads = 0u32;
        for token in args.split_whitespace() {
            if let Some(n) = token.strip_prefix("n-threads=") {
                let parsed: u32 = n
                    .parse()
                    .unwrap_or_else(|_| panic!("bad n-threads: {token}"));
                assert!(
                    parsed <= 2,
                    "each viewfinder element must cap n-threads <= 2, got {token} in: {args}"
                );
                total_threads += parsed;
            }
        }
        assert!(
            total_threads <= 3,
            "summed viewfinder n-threads must stay <= 3 (was 14 before Row 1443), got {total_threads} in: {args}"
        );
    };

    // 1. Live 1.0x preview receives compact 360x640 frames with zero transcodes and thermal-capped pipeline.
    let preview = backend
        .preview_frame(&back, res, 10, CameraFlashMode::Off)
        .unwrap();
    assert_eq!((preview.width, preview.height), (360, 640));
    assert_eq!(jpeg_dimensions(preview.bytes.as_ref()), Some((360, 640)));
    let args_1x = std::fs::read_to_string(&args_log).unwrap();
    assert_thermal_pipeline(&args_1x, 640, 360);
    assert!(!args_1x.contains("videocrop"), "{args_1x}");

    // Zero-blocking fast path hits the compact 360x640 preview slot directly.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut fast = None;
    while std::time::Instant::now() < deadline {
        if let Some(frame) = backend.try_ready_preview_frame(&back, res, 10, CameraFlashMode::Off) {
            fast = Some(frame);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let fast = fast.expect("try_ready_preview_frame must deliver compact preview frame");
    assert_eq!((fast.width, fast.height), (360, 640));

    // 2. Live 1.5x zoomed preview (Miguel's live setting) still uses strictly ONE videoscale + zero-copy videocrop!
    let preview_zoom = backend
        .preview_frame(&back, res, 15, CameraFlashMode::Off)
        .unwrap();
    assert_eq!((preview_zoom.width, preview_zoom.height), (360, 640));
    let args_15x = std::fs::read_to_string(&args_log).unwrap();
    assert_thermal_pipeline(&args_15x, 960, 540);
    assert!(
        args_15x.contains("videocrop left=160 right=160 top=90 bottom=90"),
        "1.5x zoomed viewfinder must zero-copy crop 960x540 -> 640x360 without a second videoscale: {args_15x}"
    );

    // 2b. High 3.0x zoom must still clamp upstream source caps <= 1280x960 (1280x720 for 16:9) with one videoscale
    //     and report actual post-crop, post-rotation dimensions (240x426, NOT inflated 360x640).
    let preview_zoom_3x = backend
        .preview_frame(&back, res, 30, CameraFlashMode::Off)
        .unwrap();
    assert_eq!(
        (preview_zoom_3x.width, preview_zoom_3x.height),
        (240, 426),
        "3.0x clamped viewfinder must report actual post-crop/post-rotation preview dimensions"
    );
    let args_30x = std::fs::read_to_string(&args_log).unwrap();
    assert_thermal_pipeline(&args_30x, 1280, 720);
    assert!(
        args_30x.contains("videocrop left=427 right=427 top=240 bottom=240"),
        "3.0x zoomed viewfinder must stay clamped at 1280x720 and crop cleanly without a second videoscale: {args_30x}"
    );

    // 2c. Clamped 3.0x VGA (640x480) preview reports actual 320x426 dimensions AND excludes itself from ZSL so
    //     taking a zoomed VGA photo stops preview and runs the dedicated full-resolution 480x640 capture path.
    let vga = CameraResolution {
        width: 640,
        height: 480,
    };
    let vga_zoom_3x = backend
        .preview_frame(&back, vga, 30, CameraFlashMode::Off)
        .unwrap();
    assert_eq!(
        (vga_zoom_3x.width, vga_zoom_3x.height),
        (320, 426),
        "3.0x zoomed VGA viewfinder must report actual 320x426 dimensions after 1280x960 clamp + crop"
    );
    let fast_vga_deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut fast_vga_3x = None;
    while std::time::Instant::now() < fast_vga_deadline {
        if let Some(frame) = backend.try_ready_preview_frame(&back, vga, 30, CameraFlashMode::Off) {
            fast_vga_3x = Some(frame);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let fast_vga_3x = fast_vga_3x.expect("try_ready_preview_frame must deliver 3.0x VGA frame");
    assert_eq!(
        (fast_vga_3x.width, fast_vga_3x.height),
        (320, 426),
        "try_ready_preview_frame must also report actual 320x426 dimensions at 3.0x zoom"
    );
    let vga_30x_args = std::fs::read_to_string(&args_log).unwrap();
    assert_thermal_pipeline(&vga_30x_args, 1280, 960);
    assert!(
        vga_30x_args.contains("videocrop left=427 right=427 top=320 bottom=320"),
        "3.0x zoomed VGA viewfinder must crop 1280x960 -> 426x320: {vga_30x_args}"
    );
    let out_vga_3x = temp.path().join("photo-vga-3x.jpg");
    let captured_vga_3x = backend
        .capture_photo(&back, vga, 30, CameraFlashMode::Off, &out_vga_3x)
        .unwrap();
    assert_eq!(
        (captured_vga_3x.width, captured_vga_3x.height),
        (480, 640),
        "3.0x zoomed VGA photo must preserve full selected 480x640 dimensions"
    );
    let log_after_vga_3x = std::fs::read_to_string(&events_log).unwrap();
    assert_eq!(
        log_after_vga_3x
            .lines()
            .filter(|l| *l == "dedicated_photo")
            .count(),
        1,
        "clamped 3.0x VGA viewfinder must bypass ZSL and run dedicated full-res capture: {log_after_vga_3x}"
    );
    let dedicated_vga_args = std::fs::read_to_string(&args_log).unwrap();
    assert!(
        dedicated_vga_args.contains("video/x-raw,width=640,height=480")
            && dedicated_vga_args.contains("videocrop")
            && dedicated_vga_args.contains("jpegenc quality=85"),
        "dedicated 3.0x VGA capture must run full-res quality=85 pipeline: {dedicated_vga_args}"
    );

    // 3. Full 720p photo cleanly stops the lightweight preview and runs dedicated one-shot capture.
    let out_photo = temp.path().join("photo-720p.jpg");
    let captured = backend
        .capture_photo(&back, res, 10, CameraFlashMode::Off, &out_photo)
        .unwrap();
    assert_eq!((captured.width, captured.height), (720, 1280));
    let log_text = std::fs::read_to_string(&events_log).unwrap();
    assert!(
        !log_text.contains("transcode"),
        "compact 360x640 preview must never trigger per-frame bound_jpeg_bytes transcodes: {log_text}"
    );
    assert_eq!(
        log_text.lines().filter(|l| *l == "dedicated_photo").count(),
        2,
        "both clamped 3.0x VGA capture and 720p capture must use dedicated one-shot photo pipeline: {log_text}"
    );

    backend.stop_preview();
}

#[test]
fn efficiency_cpu_detection_selects_little_cores_on_asymmetric_socs_and_none_on_symmetric() {
    use crate::phone_cores::small_cores;

    // 1. Asymmetric Snapdragon 845 layout via `cpu_capacity` (cpu0..3 = 407, cpu4..7 = 1024).
    let asym = TestTempDir::new("camera-cpu-asym-cap");
    for idx in 0..8 {
        let dir = asym.path().join(format!("cpu{idx}"));
        std::fs::create_dir_all(&dir).unwrap();
        let cap = if idx < 4 { "407\n" } else { "1024\n" };
        std::fs::write(dir.join("cpu_capacity"), cap).unwrap();
    }
    assert_eq!(small_cores(asym.path()), Some(vec![0, 1, 2, 3]));

    // Offline efficiency core is skipped rather than pinned.
    std::fs::write(asym.path().join("cpu3/online"), "0\n").unwrap();
    assert_eq!(small_cores(asym.path()), Some(vec![0, 1, 2]));

    // 2. Fallback to `cpufreq/cpuinfo_max_freq` when `cpu_capacity` is absent.
    let freq = TestTempDir::new("camera-cpu-asym-freq");
    for idx in 0..8 {
        let dir = freq.path().join(format!("cpu{idx}/cpufreq"));
        std::fs::create_dir_all(&dir).unwrap();
        let khz = if idx < 4 { "1766400\n" } else { "2649600\n" };
        std::fs::write(dir.join("cpuinfo_max_freq"), khz).unwrap();
    }
    assert_eq!(small_cores(freq.path()), Some(vec![0, 1, 2, 3]));

    // 3. Symmetric machine: all cores equal -> None (no affinity restriction).
    let sym = TestTempDir::new("camera-cpu-sym");
    for idx in 0..8 {
        let dir = sym.path().join(format!("cpu{idx}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cpu_capacity"), "1024\n").unwrap();
    }
    assert_eq!(small_cores(sym.path()), None);
}

#[cfg(target_os = "linux")]
#[test]
fn viewfinder_child_process_runs_at_lowered_nice_priority() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use super::camera_viewfinder::VIEWFINDER_CHILD_NICE;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-viewfinder-nice");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);
    let inspect = bin.join("gst-inspect-1.0");
    std::fs::write(&inspect, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&inspect, std::fs::Permissions::from_mode(0o755)).unwrap();

    let stat_file = temp.path().join("child-stat.txt");
    let gst = bin.join("gst-launch-1.0");
    std::fs::write(
        &gst,
        format!(
            "#!/bin/sh\n\
             PATH=\"$PATH:/usr/bin:/bin\"\n\
             cat /proc/$$/stat > '{}'\n\
             trap 'exit 0' INT TERM\n\
             while :; do\n\
               printf '\\377\\330\\377\\376\\000\\013frame0001\\377\\331'\n\
               sleep 0.01\n\
             done\n",
            stat_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gst, std::fs::Permissions::from_mode(0o755)).unwrap();

    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_flash_leds(Vec::new())
    .with_viewfinder_idle(Duration::from_secs(10));
    let back = backend
        .discover_cameras()
        .unwrap()
        .into_iter()
        .find(|camera| camera.name == "Back Camera (imx376)")
        .unwrap();

    backend
        .preview_frame(
            &back,
            CameraResolution {
                width: 1280,
                height: 720,
            },
            10,
            CameraFlashMode::Off,
        )
        .unwrap();
    backend.stop_preview();

    let stat = std::fs::read_to_string(&stat_file).unwrap();
    // `/proc/<pid>/stat` fields after `) `: field 3 is state (index 0), field 19 is nice (index 16).
    let after_comm = stat.rsplit_once(") ").expect("valid /proc/pid/stat").1;
    let nice: i32 = after_comm
        .split_whitespace()
        .nth(16)
        .expect("nice field in /proc/pid/stat")
        .parse()
        .unwrap();
    assert!(
        nice >= VIEWFINDER_CHILD_NICE,
        "expected viewfinder child nice >= {VIEWFINDER_CHILD_NICE}, got {nice} (stat: {stat})"
    );
}

#[test]
fn thermal_guard_state_machine_smooths_5s_average_ignores_single_spikes_and_instant_stops_at_80c() {
    use super::camera_thermal::{
        read_max_thermal_celsius, CameraThermalGuard, ThermalAction, THERMAL_AVG_WINDOW,
        THERMAL_DOWNSHIFT_SUSTAIN, THERMAL_SAMPLE_INTERVAL,
    };
    use std::time::Instant;

    let temp = TestTempDir::new("camera-thermal-state-machine");
    let zone0 = temp.path().join("thermal_zone0");
    let zone1 = temp.path().join("thermal_zone1");
    std::fs::create_dir_all(&zone0).unwrap();
    std::fs::create_dir_all(&zone1).unwrap();
    // Sentinel / invalid reading on zone1 must be ignored.
    std::fs::write(zone1.join("temp"), "-273000\n").unwrap();
    let set_c = |c: f64| {
        std::fs::write(zone0.join("temp"), format!("{}\n", (c * 1000.0) as i64)).unwrap();
    };

    let t0 = Instant::now();

    // 1. Cold-start single-sample 72 C spike (e.g. Chromium page load on Camera open) must NOT trip.
    let cold_guard = CameraThermalGuard::with_config(
        temp.path().to_path_buf(),
        THERMAL_DOWNSHIFT_SUSTAIN,
        THERMAL_AVG_WINDOW,
        THERMAL_SAMPLE_INTERVAL,
    );
    set_c(72.0);
    assert_eq!(read_max_thermal_celsius(temp.path()), Some(72.0));
    assert_eq!(cold_guard.evaluate_at(t0), ThermalAction::Normal);
    // Throttled follow-up calls within sample_interval must not fabricate extra spike samples.
    assert_eq!(
        cold_guard.evaluate_at(t0 + Duration::from_millis(200)),
        ThermalAction::Normal
    );
    // Phone settles back to 55 C across the 5 s window -> stays Normal.
    set_c(55.0);
    for s in 1..=6 {
        assert_eq!(
            cold_guard.evaluate_at(t0 + Duration::from_secs(s)),
            ThermalAction::Normal
        );
    }

    // 2. Mid-stream single-sample 72 C spike on a 55 C phone must NOT trip or downshift.
    set_c(72.0);
    assert_eq!(
        cold_guard.evaluate_at(t0 + Duration::from_secs(7)),
        ThermalAction::Normal
    );
    set_c(55.0);
    assert_eq!(
        cold_guard.evaluate_at(t0 + Duration::from_secs(8)),
        ThermalAction::Normal
    );

    // 3. Sustained >= 60 C (5 s rolling avg) for 20 s transitions to Downshift; dips below 60 C reset
    // the sustain timer; hysteresis holds between 55 C and 60 C and clears once avg < 55 C.
    let guard = CameraThermalGuard::with_config(
        temp.path().to_path_buf(),
        THERMAL_DOWNSHIFT_SUSTAIN,
        THERMAL_AVG_WINDOW,
        Duration::ZERO,
    );
    set_c(54.0);
    assert_eq!(guard.evaluate_at(t0), ThermalAction::Normal);

    // Warm up to 62 C: once the 5 s rolling average crosses 60 C (at t+6 s), hold 14 s, then cool to
    // 58.5 C so the 5 s rolling average drops below 60 C at t+24 s (18 s < 20 s) and resets warm_since.
    set_c(62.0);
    for s in 6..=20 {
        assert_eq!(
            guard.evaluate_at(t0 + Duration::from_secs(s)),
            ThermalAction::Normal,
            "must not downshift before 20 s sustained at t+{s}s"
        );
    }
    set_c(58.5);
    for s in 21..=26 {
        assert_eq!(
            guard.evaluate_at(t0 + Duration::from_secs(s)),
            ThermalAction::Normal,
            "rolling avg should drop below 60 C before 20 s at t+{s}s"
        );
    }

    // Sustained 60.0 C across 5 s window (avg reaches 60.0 C at t+32 s) for a full 20 s -> Downshift at t+52 s.
    set_c(60.0);
    for s in 27..=51 {
        assert_eq!(
            guard.evaluate_at(t0 + Duration::from_secs(s)),
            ThermalAction::Normal,
            "expected Normal before 20 s sustain completes at t+{s}s"
        );
    }
    assert_eq!(
        guard.evaluate_at(t0 + Duration::from_secs(52)),
        ThermalAction::Downshift
    );

    // Hysteresis keeps Downshift active while 5 s rolling avg is between 55 C and 60 C.
    set_c(57.0);
    for s in 53..=59 {
        assert_eq!(
            guard.evaluate_at(t0 + Duration::from_secs(s)),
            ThermalAction::Downshift
        );
    }
    // Once 5 s rolling avg cools below 55 C, Downshift clears back to Normal.
    set_c(54.0);
    for s in 60..=65 {
        let _ = guard.evaluate_at(t0 + Duration::from_secs(s));
    }
    assert_eq!(
        guard.evaluate_at(t0 + Duration::from_secs(66)),
        ThermalAction::Normal
    );

    // 4. Sustained >= 70 C across the 5 s rolling window trips Stop (even with 1.3 s frame jitter).
    let hot_guard = CameraThermalGuard::with_config(
        temp.path().to_path_buf(),
        THERMAL_DOWNSHIFT_SUSTAIN,
        THERMAL_AVG_WINDOW,
        THERMAL_SAMPLE_INTERVAL,
    );
    set_c(70.5);
    assert_eq!(hot_guard.evaluate_at(t0), ThermalAction::Normal);
    assert_eq!(
        hot_guard.evaluate_at(t0 + Duration::from_millis(1300)),
        ThermalAction::Normal
    );
    assert_eq!(
        hot_guard.evaluate_at(t0 + Duration::from_millis(2600)),
        ThermalAction::Normal
    );
    assert_eq!(
        hot_guard.evaluate_at(t0 + Duration::from_millis(3900)),
        ThermalAction::Normal
    );
    assert_eq!(
        hot_guard.evaluate_at(t0 + Duration::from_millis(5200)),
        ThermalAction::Stop
    );
    // Resetting after a stop preserves recent window samples so an immediate retry while still hot refuses.
    hot_guard.reset();
    assert_eq!(
        hot_guard.evaluate_at(t0 + Duration::from_millis(6200)),
        ThermalAction::Stop
    );

    // 5. Raw instantaneous >= 80 C stops immediately on sample 1 (cold start AND mid-stream).
    let instant_cold = CameraThermalGuard::with_config(
        temp.path().to_path_buf(),
        THERMAL_DOWNSHIFT_SUSTAIN,
        THERMAL_AVG_WINDOW,
        THERMAL_SAMPLE_INTERVAL,
    );
    set_c(80.0);
    assert_eq!(instant_cold.evaluate_at(t0), ThermalAction::Stop);

    // Mid-stream 80 C on a cool 55 C phone also stops immediately without waiting 5 s.
    assert_eq!(
        cold_guard.evaluate_at(t0 + Duration::from_secs(9)),
        ThermalAction::Stop
    );

    // 6. Empty / absent sysfs tree returns Normal cleanly.
    let empty = TestTempDir::new("camera-thermal-empty");
    let empty_guard = CameraThermalGuard::with_config(
        empty.path().to_path_buf(),
        THERMAL_DOWNSHIFT_SUSTAIN,
        THERMAL_AVG_WINDOW,
        Duration::ZERO,
    );
    assert_eq!(empty_guard.evaluate_at(t0), ThermalAction::Normal);
}

#[tokio::test]
async fn thermal_guard_downshifts_live_viewfinder_to_640x360_10fps_and_stops_with_plain_message_at_70c(
) {
    use super::camera::CameraController;
    use super::camera_linux::LinuxCameraBackend;
    use super::camera_thermal::{
        CameraThermalGuard, CAMERA_THERMAL_STOP_CODE, CAMERA_THERMAL_STOP_MESSAGE,
    };
    use super::panel::Panels;
    use crate::error::DaemonError;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    let temp = TestTempDir::new("camera-thermal-live-guard");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);
    let inspect = bin.join("gst-inspect-1.0");
    std::fs::write(&inspect, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&inspect, std::fs::Permissions::from_mode(0o755)).unwrap();

    let thermal_dir = temp.path().join("thermal");
    let zone0 = thermal_dir.join("thermal_zone0");
    std::fs::create_dir_all(&zone0).unwrap();
    let set_temp_c = |c: f64| {
        std::fs::write(zone0.join("temp"), format!("{}\n", (c * 1000.0) as i64)).unwrap();
    };
    set_temp_c(45.0);

    let args_log = temp.path().join("gst-args.log");
    let events_log = temp.path().join("gst-events.log");
    let gst = bin.join("gst-launch-1.0");
    std::fs::write(
        &gst,
        format!(
            "#!/bin/sh\n\
             PATH=\"$PATH:/usr/bin:/bin\"\n\
             LOG='{}'\n\
             ARGS='{}'\n\
             echo \"$@\" > \"$ARGS\"\n\
             trap 'echo closed >> \"$LOG\"; exit 0' INT TERM\n\
             echo start >> \"$LOG\"\n\
             i=0\n\
             while :; do\n\
               printf '\\377\\330\\377\\376\\000\\013frame%04d\\377\\331' \"$i\"\n\
               i=$((i+1))\n\
               sleep 0.01\n\
             done\n",
            events_log.display(),
            args_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gst, std::fs::Permissions::from_mode(0o755)).unwrap();

    let backend = Arc::new(
        LinuxCameraBackend::new(
            Some(temp.path().to_path_buf()),
            Some(tools),
            Duration::from_secs(10),
        )
        .with_flash_leds(Vec::new())
        .with_viewfinder_idle(Duration::from_secs(10))
        .with_thermal_guard(CameraThermalGuard::with_config(
            thermal_dir.clone(),
            Duration::from_millis(100),
            Duration::from_millis(250),
            Duration::ZERO,
        )),
    );
    let controller = Arc::new(CameraController::with_backend(
        backend,
        temp.path().join("camera.json"),
        temp.path().join("Pictures/Camera"),
    ));
    let panels = Panels::new();
    let count_event = |what: &str| {
        std::fs::read_to_string(&events_log)
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == what)
            .count()
    };

    // Configure 720p @ 1.5x zoom (Miguel's live setting: 960x540 @ 15 fps normally).
    controller
        .run(
            CameraCommand::SetSettings {
                camera_id: None,
                lens: Some(CameraFacing::Back),
                mode: None,
                resolution: Some(CameraResolution {
                    width: 1280,
                    height: 720,
                }),
                flash: None,
                timer_seconds: None,
                zoom_tenths: Some(15),
            },
            "ui",
            &panels,
        )
        .await
        .unwrap();

    // 1. Cold-start transient 72 C spike must NOT refuse StartViewfinder; once settled to 45 C,
    // preview starts normally at 960x540 @ 15 fps.
    set_temp_c(72.0);
    controller
        .run(
            CameraCommand::StartViewfinder {
                camera_id: None,
                lens: Some(CameraFacing::Back),
            },
            "ui",
            &panels,
        )
        .await
        .unwrap();
    set_temp_c(45.0);
    tokio::time::sleep(Duration::from_millis(280)).await;
    let frame_normal = controller.preview_frame_only(&panels).await.unwrap();
    assert_eq!((frame_normal.width, frame_normal.height), (360, 640));
    let args_normal = std::fs::read_to_string(&args_log).unwrap();
    assert!(
        args_normal.contains("capsfilter caps=video/x-raw !")
            && args_normal.contains("videorate drop-only=true max-rate=15")
            && args_normal.contains("video/x-raw,width=960,height=540"),
        "normal 1.5x preview should run 960x540 @ 15 fps: {args_normal}"
    );
    assert_eq!(count_event("start"), 1);

    // 2. Sustained >= 60 C (rolling avg crosses 60 C after 250 ms window, then holds 100 ms sustain):
    // automatically restarts at 640x360 @ 10 fps!
    set_temp_c(61.5);
    tokio::time::sleep(Duration::from_millis(280)).await;
    let _ = controller.preview_frame_only(&panels).await.unwrap();
    tokio::time::sleep(Duration::from_millis(130)).await;
    let frame_down = controller.preview_frame_only(&panels).await.unwrap();
    assert_eq!(
        (frame_down.width, frame_down.height),
        (240, 426),
        "downshifted 1.5x preview should report actual 640x360 cropped dims (240x426)"
    );
    let args_down = std::fs::read_to_string(&args_log).unwrap();
    assert!(
        args_down.contains("capsfilter caps=video/x-raw !")
            && args_down.contains("videorate drop-only=true max-rate=10")
            && args_down.contains("video/x-raw,width=640,height=360"),
        "thermal downshift must reconfigure viewfinder to 640x360 @ 10 fps: {args_down}"
    );
    assert_eq!(
        count_event("closed"),
        1,
        "old 15 fps pipeline must close cleanly"
    );
    assert_eq!(
        count_event("start"),
        2,
        "downshifted 10 fps pipeline must start cleanly"
    );

    // 3. Sustained >= 70 C across the rolling window stops viewfinder cleanly, clears in_use/viewfinder_open,
    // and surfaces the plain-language reason!
    set_temp_c(70.5);
    // Single-sample jump right after 61.5 C averages < 70 C and must not stop on sample 1.
    let _ = controller.preview_frame_only(&panels).await.unwrap();
    // Wait past the 250 ms window so earlier 61.5 C samples age out, then feed samples every 140 ms
    // (< 250 ms window) so the rolling average stays >= 70 C across a full 250 ms observation span.
    tokio::time::sleep(Duration::from_millis(280)).await;
    let _ = controller.preview_frame_only(&panels).await.unwrap();
    tokio::time::sleep(Duration::from_millis(140)).await;
    let _ = controller.preview_frame_only(&panels).await;
    tokio::time::sleep(Duration::from_millis(140)).await;
    let err = controller.preview_frame_only(&panels).await.unwrap_err();
    match err {
        DaemonError::MachineRequest { code, message } => {
            assert_eq!(code, CAMERA_THERMAL_STOP_CODE);
            assert_eq!(message, CAMERA_THERMAL_STOP_MESSAGE);
        }
        other => panic!("expected camera_thermal_limit MachineRequest, got {other:?}"),
    }
    assert_eq!(
        count_event("closed"),
        2,
        "thermal stop must close active gst pipeline"
    );
    let CameraResult::State { state } = controller
        .run(CameraCommand::Status {}, "ui", &panels)
        .await
        .unwrap()
    else {
        panic!("expected State");
    };
    assert!(
        !state.active.viewfinder_open,
        "viewfinder_open must clear on thermal stop"
    );
    assert!(
        !state.active.in_use,
        "camera in_use pill must clear on thermal stop"
    );

    // 4. While still >= 70 C immediately after stopping, StartViewfinder is refused with the same plain
    // message and spawns nothing.
    let start_err = controller
        .run(
            CameraCommand::StartViewfinder {
                camera_id: None,
                lens: Some(CameraFacing::Back),
            },
            "ui",
            &panels,
        )
        .await
        .unwrap_err();
    match start_err {
        DaemonError::MachineRequest { code, message } => {
            assert_eq!(code, CAMERA_THERMAL_STOP_CODE);
            assert_eq!(message, CAMERA_THERMAL_STOP_MESSAGE);
        }
        other => panic!("expected camera_thermal_limit on StartViewfinder, got {other:?}"),
    }
    assert_eq!(
        count_event("start"),
        2,
        "refused StartViewfinder must not spawn pipeline"
    );

    // 5. Once cooled to 48 C past the rolling window, StartViewfinder + PreviewFrame recovers cleanly at 15 fps.
    set_temp_c(48.0);
    tokio::time::sleep(Duration::from_millis(280)).await;
    controller
        .run(
            CameraCommand::StartViewfinder {
                camera_id: None,
                lens: Some(CameraFacing::Back),
            },
            "ui",
            &panels,
        )
        .await
        .unwrap();
    let frame_recovered = controller.preview_frame_only(&panels).await.unwrap();
    assert_eq!((frame_recovered.width, frame_recovered.height), (360, 640));
    let args_recovered = std::fs::read_to_string(&args_log).unwrap();
    assert!(args_recovered.contains("videorate drop-only=true max-rate=15"));

    controller
        .run(CameraCommand::StopViewfinder {}, "ui", &panels)
        .await
        .unwrap();
}

/// The Camera App waits for the next state instead of asking again and again.
#[tokio::test]
async fn a_changed_setting_wakes_who_waits_for_the_camera() {
    let temp = TestTempDir::new("camera-wait");
    let (services, _save_dir) = test_services(&temp);
    let before = match services
        .handle_camera_for_actor(CameraCommand::Status {}, "ui")
        .await
        .unwrap()
    {
        CameraResult::State { state } => state.revision,
        _ => panic!("expected State"),
    };
    let settings = CameraCommand::SetSettings {
        camera_id: None,
        lens: None,
        resolution: None,
        flash: None,
        timer_seconds: Some(3),
        zoom_tenths: None,
        mode: None,
    };
    let (woken, changed) = tokio::join!(
        services.wait_camera_change(before, Duration::from_secs(2)),
        async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            services.handle_camera_for_actor(settings, "ui").await
        }
    );
    changed.unwrap();
    assert!(woken.0 && woken.1 > before, "{woken:?}");
}

/// Build a valid minimal 8x8 grayscale baseline JPEG with a constant luminance `luma` (0..=255),
/// using Q[0]=1 and minimal 1-symbol DC/AC Huffman tables so `jpeg_mean_luma` decodes exact DC.
fn synthetic_solid_luma_jpeg(luma: u8) -> Vec<u8> {
    let dc_val = (i32::from(luma) - 128) * 8;
    let abs = dc_val.unsigned_abs();
    let (s, extra_bits) = if dc_val == 0 {
        (0u8, 0u32)
    } else {
        let bits = (32 - abs.leading_zeros()) as u8;
        let encoded = if dc_val > 0 {
            abs
        } else {
            ((1u32 << bits) - 1) - abs
        };
        (bits, encoded)
    };
    let mut out = vec![0xFF, 0xD8]; // SOI
                                    // DQT: table 0, 8-bit, all 1s (Q[0] = 1)
    out.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x43, 0x00]);
    out.extend_from_slice(&[1u8; 64]);
    // SOF0: 8-bit, 8x8, 1 component (id=1, 1x1, qt=0)
    out.extend_from_slice(&[
        0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x08, 0x00, 0x08, 0x01, 0x01, 0x11, 0x00,
    ]);
    // DHT DC table 0: 1 symbol of length 1 -> code `0` maps to `s`
    out.extend_from_slice(&[0xFF, 0xC4, 0x00, 0x14, 0x00, 1]);
    out.extend_from_slice(&[0u8; 15]);
    out.push(s);
    // DHT AC table 0: 1 symbol of length 1 -> code `0` maps to 0x00 (EOB)
    out.extend_from_slice(&[0xFF, 0xC4, 0x00, 0x14, 0x10, 1]);
    out.extend_from_slice(&[0u8; 15]);
    out.push(0x00);
    // SOS: 1 component (id=1, dc=0, ac=0)
    out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
    // Bitstream: DC huff `0` (1 bit) + extra_bits (`s` bits) + AC EOB `0` (1 bit), padded with 1s.
    let mut bit_buf = 0u32;
    let mut bit_len = 0u8;
    fn push_bits(val: u32, n: u8, bit_buf: &mut u32, bit_len: &mut u8, dst: &mut Vec<u8>) {
        for i in (0..n).rev() {
            *bit_buf = (*bit_buf << 1) | ((val >> i) & 1);
            *bit_len += 1;
            if *bit_len == 8 {
                let b = (*bit_buf & 0xFF) as u8;
                dst.push(b);
                if b == 0xFF {
                    dst.push(0x00);
                }
                *bit_buf = 0;
                *bit_len = 0;
            }
        }
    }
    push_bits(0, 1, &mut bit_buf, &mut bit_len, &mut out);
    if s > 0 {
        push_bits(extra_bits, s, &mut bit_buf, &mut bit_len, &mut out);
    }
    push_bits(0, 1, &mut bit_buf, &mut bit_len, &mut out);
    if bit_len > 0 {
        let pad = 8 - bit_len;
        push_bits((1u32 << pad) - 1, pad, &mut bit_buf, &mut bit_len, &mut out);
    }
    out.extend_from_slice(&[0xFF, 0xD9]); // EOI
    out
}

#[test]
fn row2471_exposure_settler_recorded_series_lamplight_dark_and_already_settled() {
    use super::camera_settle::{
        jpeg_mean_luma, PhotoExposureSettler, SettleDecision, PHOTO_MAX_SETTLE_WAIT,
    };

    // 1. Verify pure-Rust JPEG DC luma accuracy across dark/lamplight/daylight values.
    for expected in [17u8, 42, 117, 200] {
        let jpg = synthetic_solid_luma_jpeg(expected);
        let got = jpeg_mean_luma(&jpg).expect("valid baseline JPEG must decode mean luma");
        assert!(
            (got - f32::from(expected)).abs() <= 1.0,
            "expected luma ~{expected}, got {got}"
        );
    }

    // 2. Lamplight series (recorded OnePlus 6 ramp: frame 8 is ~42/255, settled is ~117/255):
    //    must NOT stop at frame 8 and must take once brightness stands still near 117/255.
    let lamplight = [
        0.0f32, 0.0, 0.0, 17.0, 25.0, 34.0, 42.0, 52.0, 63.0, 75.0, 88.0, 100.0, 110.0, 115.0,
        117.0, 117.5, 117.2, 117.1,
    ];
    let mut settler = PhotoExposureSettler::default();
    let mut chosen = None;
    for (idx, &luma) in lamplight.iter().enumerate() {
        let frame = (idx + 1) as u32;
        let elapsed = Duration::from_millis(u64::from(frame - 1) * 44);
        if settler.observe(frame, elapsed, Some(luma)) == SettleDecision::TakeNow {
            chosen = Some((frame, luma, elapsed));
            break;
        }
    }
    let (frame, luma, elapsed) = chosen.expect("lamplight series must settle");
    assert!(
        frame > 8 && luma >= 115.0 && elapsed < PHOTO_MAX_SETTLE_WAIT,
        "lamplight must wait past frame 8 (42/255) until settled (~117/255): frame={frame} luma={luma} elapsed={elapsed:?}"
    );

    // 3. Already-settled series (daylight / warm sensor): must finish at frame 8 with 0 added delay.
    let already_settled = [120.0f32, 120.4, 119.8, 120.1, 120.0, 120.2, 119.9, 120.0];
    let mut settled_state = PhotoExposureSettler::default();
    let mut settled_frame = None;
    for (idx, &luma) in already_settled.iter().enumerate() {
        let frame = (idx + 1) as u32;
        let elapsed = Duration::from_millis(u64::from(frame - 1) * 33);
        if settled_state.observe(frame, elapsed, Some(luma)) == SettleDecision::TakeNow {
            settled_frame = Some(frame);
            break;
        }
    }
    assert_eq!(
        settled_frame,
        Some(8),
        "already-settled scene must take at frame 8 with zero added delay"
    );

    // 4. Dark room (flat 17/255 studio black): must NOT hang, finishes cleanly <= 2.5 s.
    let mut dark_state = PhotoExposureSettler::default();
    let mut dark_chosen = None;
    for frame in 1..=90u32 {
        let luma = if frame <= 3 { 0.0 } else { 17.0 };
        let elapsed = Duration::from_millis(u64::from(frame - 1) * 44);
        if dark_state.observe(frame, elapsed, Some(luma)) == SettleDecision::TakeNow {
            dark_chosen = Some((frame, elapsed));
            break;
        }
    }
    let (dark_frame, dark_elapsed) = dark_chosen.expect("dark room must not hang");
    assert!(
        dark_frame > 8 && dark_elapsed <= PHOTO_MAX_SETTLE_WAIT,
        "dark room must settle cleanly within cap: frame={dark_frame} elapsed={dark_elapsed:?}"
    );

    // 5. Perpetually climbing scene: hard cap at 2.5 s takes what it has and never hangs.
    let mut slow_state = PhotoExposureSettler::default();
    let mut slow_chosen = None;
    for frame in 1..=90u32 {
        let luma = (f32::from(frame as u16) * 5.0).min(240.0);
        let elapsed = Duration::from_millis(u64::from(frame - 1) * 150);
        if slow_state.observe(frame, elapsed, Some(luma)) == SettleDecision::TakeNow {
            slow_chosen = Some((frame, elapsed));
            break;
        }
    }
    let (_, slow_elapsed) = slow_chosen.expect("slow ramp must hit 2.5 s cap");
    assert!(
        slow_elapsed >= PHOTO_MAX_SETTLE_WAIT && slow_elapsed < Duration::from_secs(3),
        "slow ramp must terminate at 2.5 s cap: {slow_elapsed:?}"
    );
}

#[test]
fn row2471_libcamerasrc_photo_waits_for_lamplight_settle_end_to_end() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use super::camera_settle::jpeg_mean_luma;
    use std::os::unix::fs::PermissionsExt;

    let temp = TestTempDir::new("camera-row2471-lamplight");
    let led = temp.path().join("led");
    std::fs::write(&led, "0").unwrap();
    let (tools, _seen) = fake_camera_tools(temp.path(), &led);
    let bin = std::path::PathBuf::from(&tools);
    let inspect = bin.join("gst-inspect-1.0");
    std::fs::write(&inspect, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&inspect, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Write a recorded lamplight JPEG sequence: frame 8 is dark (42/255), frames 14..18 settle at 117/255.
    let sequence = [
        17u8, 17, 17, 22, 28, 34, 38, 42, 54, 68, 82, 96, 108, 115, 117, 117, 117, 117,
    ];
    let stream_file = temp.path().join("lamplight-stream.mjpg");
    let mut stream_bytes = Vec::new();
    for &y in &sequence {
        stream_bytes.extend_from_slice(&synthetic_solid_luma_jpeg(y));
    }
    std::fs::write(&stream_file, &stream_bytes).unwrap();

    let gst = bin.join("gst-launch-1.0");
    std::fs::write(
        &gst,
        format!(
            "#!/bin/sh\nPATH=\"$PATH:/usr/bin:/bin\"\ntrap 'exit 0' INT TERM\ncat '{}'\ni=0; while [ \"$i\" -lt 100 ]; do sleep 0.05; i=$((i+1)); done\n",
            stream_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gst, std::fs::Permissions::from_mode(0o755)).unwrap();

    let backend = LinuxCameraBackend::new(
        Some(temp.path().to_path_buf()),
        Some(tools),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new());
    let front = backend
        .discover_cameras()
        .unwrap()
        .into_iter()
        .find(|camera| camera.name == "Front Camera (imx371)")
        .unwrap();
    let out_path = temp.path().join("selfie.jpg");
    let t0 = std::time::Instant::now();
    backend
        .capture_photo(
            &front,
            CameraResolution {
                width: 1280,
                height: 720,
            },
            10,
            CameraFlashMode::Off,
            &out_path,
        )
        .unwrap();
    let elapsed = t0.elapsed();
    let saved = std::fs::read(&out_path).unwrap();
    let saved_luma = jpeg_mean_luma(&saved).expect("saved photo must be a valid JPEG");
    assert!(
        saved_luma >= 115.0,
        "lamplight photo must save settled ~117/255 frame, not frame 8 (42/255): got {saved_luma}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "must stop stream as soon as brightness settles instead of waiting for sleep/EOF: {elapsed:?}"
    );
}

#[test]
fn row2471_review_regressions_malformed_sof_slow_cross_early_exit_and_epipe_free_teardown() {
    use super::camera::CameraBackend;
    use super::camera_linux::LinuxCameraBackend;
    use super::camera_settle::{jpeg_mean_luma, PhotoExposureSettler, SettleDecision};
    use std::os::unix::fs::PermissionsExt;

    // 1. P2 #4: malformed SOF0 declaring num_comp = 5 must return None (never panic).
    let mut bad_sof = vec![0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x43, 0x00];
    bad_sof.extend_from_slice(&[1u8; 64]);
    // SOF0 with 5 components (length = 2 + 6 + 5*3 = 23 = 0x0017)
    bad_sof.extend_from_slice(&[
        0xFF, 0xC0, 0x00, 0x17, 0x08, 0x00, 0x08, 0x00, 0x08, 0x05, 1, 0x11, 0, 2, 0x11, 0, 3,
        0x11, 0, 4, 0x11, 0, 5, 0x11, 0,
    ]);
    bad_sof.extend_from_slice(&[0xFF, 0xD9]);
    assert_eq!(
        jpeg_mean_luma(&bad_sof),
        None,
        "SOF0 with num_comp > 4 must return None without panicking"
    );

    // 2. P3 #5: slow ramp crossing above PHOTO_DARK_FLOOR_LUMA (20.0) in <2.0 steps must NOT
    //    carry over dark-floor stability and stop on the first frame > 20.0.
    let slow_cross = [
        17.0f32, 17.0, 17.0, 17.0, 17.0, 17.0, 18.5, 20.2, 21.8, 25.0, 35.0, 55.0, 80.0, 100.0,
        100.5, 100.2, 100.3,
    ];
    let mut settler = PhotoExposureSettler::default();
    let mut chosen = None;
    for (idx, &luma) in slow_cross.iter().enumerate() {
        let frame = (idx + 1) as u32;
        let elapsed = Duration::from_millis(u64::from(frame - 1) * 44);
        if settler.observe(frame, elapsed, Some(luma)) == SettleDecision::TakeNow {
            chosen = Some((frame, luma));
            break;
        }
    }
    let (frame, luma) = chosen.expect("slow-crossing ramp must settle at peak");
    assert!(
        luma >= 99.0 && frame >= 16,
        "must reset dark-floor stability when crossing 20.0/255: stopped early at frame={frame} luma={luma}"
    );

    // 3. P2 #3: early gst-launch-1.0 failure after emitting 2 dark frames must return Err and NOT save.
    let temp_err = TestTempDir::new("camera-row2471-early-fail");
    let led_err = temp_err.path().join("led");
    std::fs::write(&led_err, "0").unwrap();
    let (tools_err, _seen) = fake_camera_tools(temp_err.path(), &led_err);
    let bin_err = std::path::PathBuf::from(&tools_err);
    std::fs::write(bin_err.join("gst-inspect-1.0"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(
        bin_err.join("gst-inspect-1.0"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let dark_two = temp_err.path().join("dark2.mjpg");
    let mut two_bytes = synthetic_solid_luma_jpeg(17);
    two_bytes.extend_from_slice(&synthetic_solid_luma_jpeg(17));
    std::fs::write(&dark_two, &two_bytes).unwrap();
    let gst_err = bin_err.join("gst-launch-1.0");
    std::fs::write(
        &gst_err,
        format!(
            "#!/bin/sh\nPATH=\"$PATH:/usr/bin:/bin\"\ncat '{}'\necho 'sensor pipeline error' >&2\nexit 1\n",
            dark_two.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gst_err, std::fs::Permissions::from_mode(0o755)).unwrap();
    let backend_err = LinuxCameraBackend::new(
        Some(temp_err.path().to_path_buf()),
        Some(tools_err),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new());
    let front_err = backend_err
        .discover_cameras()
        .unwrap()
        .into_iter()
        .find(|c| c.name == "Front Camera (imx371)")
        .unwrap();
    let err_out = temp_err.path().join("should-not-exist.jpg");
    let res = backend_err.capture_photo(
        &front_err,
        CameraResolution {
            width: 1280,
            height: 720,
        },
        10,
        CameraFlashMode::Off,
        &err_out,
    );
    assert!(
        res.is_err(),
        "early non-zero gst-launch exit after 2 dark frames must fail, not silently succeed"
    );
    assert!(
        !err_out.exists(),
        "failed early capture must not leave a saved photo on disk"
    );

    // 4. P2 #2: stdout_reader keeps draining stdout after TakeNow so child receives clean SIGINT
    //    instead of dying from SIGPIPE/EPIPE while streaming large frames.
    let temp_pipe = TestTempDir::new("camera-row2471-graceful-teardown");
    let led_pipe = temp_pipe.path().join("led");
    std::fs::write(&led_pipe, "0").unwrap();
    let (tools_pipe, _seen) = fake_camera_tools(temp_pipe.path(), &led_pipe);
    let bin_pipe = std::path::PathBuf::from(&tools_pipe);
    std::fs::write(bin_pipe.join("gst-inspect-1.0"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(
        bin_pipe.join("gst-inspect-1.0"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let settled_frame = temp_pipe.path().join("settled.jpg");
    std::fs::write(&settled_frame, synthetic_solid_luma_jpeg(120)).unwrap();
    let pad_blob = temp_pipe.path().join("pad256k.bin");
    std::fs::write(&pad_blob, vec![0xAAu8; 256 * 1024]).unwrap();
    let signal_log = temp_pipe.path().join("signal.log");
    let gst_pipe = bin_pipe.join("gst-launch-1.0");
    std::fs::write(
        &gst_pipe,
        format!(
            "#!/bin/sh\nPATH=\"$PATH:/usr/bin:/bin\"\nSIGLOG='{}'\ntrap 'echo sigint >> \"$SIGLOG\"; exit 0' INT\ntrap 'echo sigpipe >> \"$SIGLOG\"; exit 141' PIPE\ni=0\nwhile [ \"$i\" -lt 8 ]; do cat '{}'; i=$((i+1)); done\n# Keep streaming >256 KiB until SIGINT arrives; an early closed pipe would trigger SIGPIPE.\nwhile :; do cat '{}' || {{ echo write_err >> \"$SIGLOG\"; exit 1; }}; sleep 0.02; done\n",
            signal_log.display(),
            settled_frame.display(),
            pad_blob.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gst_pipe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let backend_pipe = LinuxCameraBackend::new(
        Some(temp_pipe.path().to_path_buf()),
        Some(tools_pipe),
        Duration::from_secs(10),
    )
    .with_quirks(reference_pack_quirks())
    .with_flash_leds(Vec::new());
    let front_pipe = backend_pipe
        .discover_cameras()
        .unwrap()
        .into_iter()
        .find(|c| c.name == "Front Camera (imx371)")
        .unwrap();
    let pipe_out = temp_pipe.path().join("graceful.jpg");
    backend_pipe
        .capture_photo(
            &front_pipe,
            CameraResolution {
                width: 1280,
                height: 720,
            },
            10,
            CameraFlashMode::Off,
            &pipe_out,
        )
        .unwrap();
    let sigs = std::fs::read_to_string(&signal_log).unwrap_or_default();
    assert!(
        sigs.contains("sigint") && !sigs.contains("sigpipe") && !sigs.contains("write_err"),
        "stdout_reader must keep draining until SIGINT teardown completes without SIGPIPE/EPIPE: {sigs:?}"
    );
}
