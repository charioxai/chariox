// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Photos and videos deleted in Camera, kept for a day so that Undo can bring them back.
//!
//! A deleted file and its details wait in `<camera folder>/.deleted/<time of deletion>/`. That is
//! the same disk, so nothing is copied, and the folder alone says what can come back and until when.
//! The machine's Trash does not fit here: it never lets go of anything, and deleting photos would
//! then never free space on a phone.
use std::path::{Path, PathBuf};

use super::camera::{media_kind, sidecar_path};
use crate::error::DaemonError;
use crate::local::CameraDeletedItem;

const DELETED_DIR: &str = ".deleted";
/// How long a deleted photo or video can be brought back. Todo keeps deleted Todos as long.
const KEPT_FOR_MS: u64 = 24 * 60 * 60 * 1000;
/// A capture needs room: below this much free space the oldest deleted files go first.
pub(super) const ROOM_FOR_CAPTURE_BYTES: u64 = 512 * 1024 * 1024;

pub(super) fn put_aside(save_dir: &Path, media: &Path, now_ms: u64) -> std::io::Result<()> {
    let folder = save_dir.join(DELETED_DIR).join(now_ms.to_string());
    std::fs::create_dir_all(&folder)?;
    let kept = folder.join(media.file_name().unwrap_or_default());
    std::fs::rename(media, &kept)?;
    // Not every photo in the folder has details: the person may have put it there.
    let _ = std::fs::rename(sidecar_path(media), sidecar_path(&kept));
    Ok(())
}

/// What can still come back, newest deletion first.
pub(super) fn list(save_dir: &Path, now_ms: u64, limit: usize) -> Vec<CameraDeletedItem> {
    let mut items = Vec::new();
    for (deleted_at_ms, folder) in deletions(save_dir) {
        if is_over(deleted_at_ms, now_ms) || items.len() >= limit {
            break;
        }
        for file in files_of(&folder) {
            let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some((kind, _)) = media_kind(&file) else {
                continue;
            };
            items.push(CameraDeletedItem {
                path: save_dir.join(name).display().to_string(),
                name: name.to_owned(),
                kind,
                deleted_at_ms,
            });
        }
    }
    items.truncate(limit);
    items
}

/// Puts the photo or video `original` names back where it was. Never overwrites another file.
pub(super) fn bring_back(save_dir: &Path, original: &Path, now_ms: u64) -> Result<(), DaemonError> {
    let name = original.file_name().unwrap_or_default();
    let in_place = original.symlink_metadata().is_ok();
    let kept = deletions(save_dir)
        .into_iter()
        .take_while(|(deleted_at_ms, _)| !is_over(*deleted_at_ms, now_ms))
        .map(|(_, folder)| folder.join(name))
        .find(|file| media_kind(file).is_some() && file.is_file());
    let refuse = |code: &str, message: String| {
        Err(DaemonError::MachineRequest {
            code: code.into(),
            message,
        })
    };
    let Some(kept) = kept else {
        return if in_place {
            refuse(
                "camera_media_not_deleted",
                "This photo or video is not deleted.".into(),
            )
        } else {
            refuse(
                "camera_media_not_kept",
                "This photo or video can no longer be brought back.".into(),
            )
        };
    };
    if in_place {
        return refuse(
            "camera_media_name_taken",
            "The Camera folder has another file with this name. Rename that file in Files, then try again.".into(),
        );
    }
    // The details go first, so the photo never shows without them.
    let _ = std::fs::rename(sidecar_path(&kept), sidecar_path(original));
    if let Err(error) = std::fs::rename(&kept, original) {
        return refuse(
            "camera_media_undo_failed",
            format!("Could not bring back this photo or video: {error}"),
        );
    }
    if let Some(folder) = kept.parent() {
        let _ = std::fs::remove_dir(folder);
    }
    Ok(())
}

/// Removes for good what was deleted more than a day ago.
pub(super) fn drop_over(save_dir: &Path, now_ms: u64) {
    for (deleted_at_ms, folder) in deletions(save_dir) {
        if is_over(deleted_at_ms, now_ms) {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// Removes the oldest deleted files until `needed` bytes are free on the camera folder's disk.
pub(super) fn make_room(save_dir: &Path, needed: u64) {
    drop_oldest_while_short(save_dir, needed, || fs2::available_space(save_dir));
}

/// Free space that cannot be read is not short space: then nothing is removed.
pub(super) fn drop_oldest_while_short(
    save_dir: &Path,
    needed: u64,
    free_space: impl Fn() -> std::io::Result<u64>,
) {
    for (_, folder) in deletions(save_dir).into_iter().rev() {
        let Ok(free) = free_space() else {
            return;
        };
        if free >= needed {
            return;
        }
        let _ = std::fs::remove_dir_all(folder);
    }
}

fn is_over(deleted_at_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(deleted_at_ms) >= KEPT_FOR_MS
}

/// The folder of each deletion with its time, newest first.
fn deletions(save_dir: &Path) -> Vec<(u64, PathBuf)> {
    let mut folders: Vec<(u64, PathBuf)> = files_of(&save_dir.join(DELETED_DIR))
        .filter_map(|path| {
            let deleted_at_ms = path.file_name()?.to_str()?.parse().ok()?;
            Some((deleted_at_ms, path))
        })
        .collect();
    folders.sort_unstable_by(|a, b| b.cmp(a));
    folders
}

fn files_of(folder: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
}
