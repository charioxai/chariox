use super::camera_linux::parse_pipewire_camera_nodes;
use super::{DeviceEnvironment, DeviceServices, Followed};
use crate::local::{
    CameraAgentPolicy, CameraCaptureMode, CameraCommand, CameraFacing, CameraFlashMode,
    CameraMediaKind, CameraResolution, CameraResult, DeviceArea, DeviceAvailability, DeviceCommand,
    DeviceResult,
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

#[tokio::test]
async fn camera_policy_persists_and_wait_change_wakes_on_update() {
    let temp = TestTempDir::new("camera-policy");
    let (services, save_dir) = test_services(&temp);

    let rev0 = match services
        .handle_camera_for_actor(CameraCommand::Status {}, "ui")
        .await
        .unwrap()
    {
        CameraResult::State { state } => state.revision,
        _ => panic!("expected State"),
    };
    let services = std::sync::Arc::new(services);
    let waiter = {
        let s = services.clone();
        tokio::spawn(async move { s.wait_camera_change(rev0, Duration::from_secs(2)).await })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    services
        .handle_camera_for_actor(
            CameraCommand::SetPolicy {
                allow_agents: CameraAgentPolicy::Deny,
            },
            "ui",
        )
        .await
        .unwrap();
    let (changed, rev1) = waiter.await.unwrap();
    assert!(changed);
    assert!(rev1 > rev0);

    // Reloading controller from the same settings dir preserves policy.
    let reloaded =
        DeviceServices::with_mock_camera(DeviceEnvironment::without_buses(temp.path()), save_dir);
    assert_eq!(
        reloaded.camera_policy().allow_agents,
        CameraAgentPolicy::Deny
    );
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
    let nodes = parse_pipewire_camera_nodes(&dump, true);
    assert_eq!(nodes.len(), 3);
    assert_eq!(nodes[0].device.facing, CameraFacing::Back);
    assert!(nodes[0].device.has_flash);
    assert_eq!(nodes[0].device.rotation_degrees, 90);
    assert_eq!(nodes[2].device.facing, CameraFacing::Front);
    assert!(!nodes[2].device.has_flash);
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
fn camera_approval_card_copy_is_registered_on_card_action() {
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
        "camera_access_action_set_policy",
        "camera_access_action_status",
    ] {
        let value = crate::session::runtime_card_copy("card_action", key)
            .unwrap_or_else(|| panic!("missing registered card_action copy key: {key}"));
        assert!(!value.trim().is_empty(), "empty copy for {key}");
    }
}
