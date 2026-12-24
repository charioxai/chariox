// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1762: a photo or video deleted in Camera comes back with Undo, for a day.
use std::path::{Path, PathBuf};

use super::{camera_deleted, DeviceEnvironment, DeviceServices};
use crate::error::DaemonError;
use crate::local::{CameraCommand, CameraMediaKind, CameraResult, CameraState};
use crate::test_temp_dir::TestTempDir;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

fn services(temp: &TestTempDir) -> (DeviceServices, PathBuf) {
    let save_dir = temp.path().join("Pictures").join("Camera");
    let env = DeviceEnvironment::without_buses(temp.path());
    (
        DeviceServices::with_mock_camera(env, save_dir.clone()),
        save_dir,
    )
}

async fn ask(services: &DeviceServices, command: CameraCommand) -> CameraResult {
    try_ask(services, command).await.unwrap()
}

async fn try_ask(
    services: &DeviceServices,
    command: CameraCommand,
) -> Result<CameraResult, DaemonError> {
    services.handle_camera_for_actor(command, "ui").await
}

async fn status(services: &DeviceServices) -> CameraState {
    match ask(services, CameraCommand::Status {}).await {
        CameraResult::State { state } => state,
        other => panic!("expected State, got {other:?}"),
    }
}

async fn delete(services: &DeviceServices, path: &str) -> CameraState {
    match ask(services, CameraCommand::DeleteMedia { path: path.into() }).await {
        CameraResult::Deleted { state, .. } => state,
        other => panic!("expected Deleted, got {other:?}"),
    }
}

async fn undo(services: &DeviceServices, path: &str) -> Result<CameraState, String> {
    match try_ask(services, CameraCommand::UndoDelete { path: path.into() }).await {
        Ok(CameraResult::Restored { state, .. }) => Ok(state),
        Ok(other) => panic!("expected Restored, got {other:?}"),
        Err(error) => Err(error.to_string()),
    }
}

/// Makes the one deletion that waits in `save_dir` `age_ms` older.
fn age_deletion(save_dir: &Path, age_ms: u64) {
    let deleted = save_dir.join(".deleted");
    let folder = std::fs::read_dir(&deleted)
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let at: u64 = folder.file_name().to_str().unwrap().parse().unwrap();
    std::fs::rename(folder.path(), deleted.join((at - age_ms).to_string())).unwrap();
}

#[tokio::test]
async fn row_1762_a_deleted_photo_and_video_come_back_unchanged_also_after_a_restart() {
    let temp = TestTempDir::new("camera-undo");
    let (services, save_dir) = services(&temp);
    for command in [
        serde_json::json!({ "action": "capture_photo" }),
        serde_json::json!({ "action": "capture_video", "duration_seconds": 1 }),
    ] {
        ask(&services, serde_json::from_value(command).unwrap()).await;
    }
    let before = status(&services).await.gallery;
    assert_eq!(before.len(), 2);
    let bytes: Vec<_> = before
        .iter()
        .map(|item| std::fs::read(&item.path).unwrap())
        .collect();

    for item in &before {
        delete(&services, &item.path).await;
        assert!(!Path::new(&item.path).exists());
        // Two deletions in one millisecond have no order; a person's never fall that close.
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let state = status(&services).await;
    assert!(state.gallery.is_empty());
    let deleted: Vec<_> = state.deleted.iter().map(|item| &item.path).collect();
    assert_eq!(
        deleted,
        [&before[1].path, &before[0].path],
        "newest deletion first"
    );
    let CameraResult::Gallery { items, deleted, .. } =
        ask(&services, CameraCommand::Gallery { limit: None }).await
    else {
        panic!("expected Gallery");
    };
    assert!(items.is_empty());
    assert_eq!(deleted, state.deleted, "an agent that lists sees them too");

    drop(services);
    let env = DeviceEnvironment::without_buses(temp.path());
    let services = DeviceServices::with_mock_camera(env, save_dir.clone());
    for item in &before {
        undo(&services, &item.path).await.unwrap();
    }
    let state = status(&services).await;
    assert_eq!(state.gallery, before, "same time, size and details");
    assert!(state.deleted.is_empty());
    for (item, bytes) in before.iter().zip(&bytes) {
        assert_eq!(&std::fs::read(&item.path).unwrap(), bytes);
    }
    let left = std::fs::read_dir(save_dir.join(".deleted")).unwrap();
    assert_eq!(left.count(), 0);
}

#[tokio::test]
async fn row_1762_a_deleted_photo_is_gone_after_a_day_and_not_before() {
    let temp = TestTempDir::new("camera-undo-day");
    let (services, save_dir) = services(&temp);
    std::fs::create_dir_all(&save_dir).unwrap();
    let photo = save_dir.join("garden.jpg");
    std::fs::write(&photo, "a made-up picture").unwrap();
    let path = photo.display().to_string();

    let state = delete(&services, &path).await;
    assert_eq!(state.deleted[0].kind, CameraMediaKind::Photo);
    age_deletion(&save_dir, DAY_MS - 60_000);
    assert_eq!(undo(&services, &path).await.unwrap().gallery.len(), 1);

    delete(&services, &path).await;
    age_deletion(&save_dir, DAY_MS);
    assert!(status(&services).await.deleted.is_empty());
    let refused = undo(&services, &path).await.unwrap_err();
    assert!(
        refused.contains("can no longer be brought back"),
        "{refused}"
    );

    // The next start or change removes it for good.
    let env = DeviceEnvironment::without_buses(temp.path());
    drop(DeviceServices::with_mock_camera(env, save_dir.clone()));
    let left = std::fs::read_dir(save_dir.join(".deleted")).unwrap();
    assert_eq!(left.count(), 0);
}

#[tokio::test]
async fn row_1762_undo_never_overwrites_and_names_what_it_cannot_do() {
    let temp = TestTempDir::new("camera-undo-refusals");
    let (services, save_dir) = services(&temp);
    std::fs::create_dir_all(&save_dir).unwrap();
    let photo = save_dir.join("garden.jpg");
    let path = photo.display().to_string();
    std::fs::write(&photo, "first").unwrap();

    let refused = undo(&services, &path).await.unwrap_err();
    assert!(refused.contains("is not deleted"), "{refused}");
    let outside = temp.path().join("garden.jpg").display().to_string();
    let refused = undo(&services, &outside).await.unwrap_err();
    assert!(refused.contains("inside the Camera folder"), "{refused}");

    delete(&services, &path).await;
    std::fs::write(&photo, "second").unwrap();
    let refused = undo(&services, &path).await.unwrap_err();
    assert!(refused.contains("another file with this name"), "{refused}");
    assert_eq!(std::fs::read_to_string(&photo).unwrap(), "second");

    std::fs::rename(&photo, save_dir.join("other.jpg")).unwrap();
    undo(&services, &path).await.unwrap();
    assert_eq!(std::fs::read_to_string(&photo).unwrap(), "first");
}

#[test]
fn row_1762_deleted_photos_make_room_only_when_space_is_short() {
    let temp = TestTempDir::new("camera-undo-room");
    let save_dir = temp.path();
    for (name, at_ms) in [("old.jpg", 1_000), ("new.jpg", 2_000)] {
        let photo = save_dir.join(name);
        std::fs::write(&photo, name).unwrap();
        camera_deleted::put_aside(save_dir, &photo, at_ms).unwrap();
    }
    std::fs::write(save_dir.join("kept.jpg"), "kept").unwrap();
    let names = || -> Vec<_> {
        let items = camera_deleted::list(save_dir, 3_000, 10);
        items.into_iter().map(|item| item.name).collect()
    };
    camera_deleted::make_room(save_dir, 0);
    assert_eq!(names(), ["new.jpg", "old.jpg"]);
    camera_deleted::drop_oldest_while_short(save_dir, u64::MAX, || {
        Err(std::io::Error::other("the disk did not answer"))
    });
    assert_eq!(names(), ["new.jpg", "old.jpg"], "unreadable free space");
    camera_deleted::make_room(save_dir, u64::MAX);
    assert!(names().is_empty());
    assert!(save_dir.join("kept.jpg").exists());
}
