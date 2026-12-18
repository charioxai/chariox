//! An upload ID belongs to an attempt, rather than to every upload of one path.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use sha2::{Digest, Sha256};
use uuid::Uuid;

struct Started {
    id: Uuid,
    revision: String,
    active_at: Instant,
    hasher: Option<Sha256>,
    hashed_len: u64,
}

static STARTED: LazyLock<Mutex<HashMap<PathBuf, Started>>> = LazyLock::new(Default::default);
const CAP: usize = 4096;

/// Stat can identify a resumable partial after a kernel restart. The version includes its
/// device, inode, length and nanosecond modification/change times; an inode alone can be reused.
pub(super) fn resumable_id(metadata: &std::fs::Metadata) -> Uuid {
    let digest = Sha256::digest(crate::agent_file_copy::revision(metadata).as_bytes());
    Uuid::from_bytes(
        digest[..16]
            .try_into()
            .expect("a SHA-256 holds sixteen bytes"),
    )
}

// During out-of-order startup the parent may not exist yet. Once it exists, aliases of
// that parent must address the same staging record as the offset-zero opener.
pub(super) fn identity_path(path: &Path) -> PathBuf {
    path.parent()
        .and_then(|parent| parent.canonicalize().ok())
        .map(|parent| parent.join(path.file_name().unwrap_or_default()))
        .unwrap_or_else(|| path.to_path_buf())
}

pub(super) fn known(id: Uuid) -> bool {
    STARTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .any(|a| a.id == id)
}

pub(super) fn matches(path: &Path, id: Uuid, metadata: &std::fs::Metadata) -> bool {
    let revision = crate::agent_file_copy::revision(metadata);
    STARTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&identity_path(path))
        .is_some_and(|a| a.id == id && a.revision == revision)
        || id == resumable_id(metadata)
}

pub(super) fn begin(path: &Path, id: Uuid, metadata: &std::fs::Metadata) -> bool {
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    if !is_current(path, metadata) {
        return false;
    }
    let hasher = (metadata.len() == 0).then(Sha256::new);
    insert(&mut started, path, id, metadata, hasher, 0);
    true
}

pub(super) fn claim(path: &Path, id: Uuid, metadata: &std::fs::Metadata) -> bool {
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    let revision = crate::agent_file_copy::revision(metadata);
    let key = identity_path(path);
    let known = started
        .get(&key)
        .is_some_and(|a| a.id == id && a.revision == revision);
    if !is_current(path, metadata) || (!known && id != resumable_id(metadata)) {
        return false;
    }
    if let Some(existing) = started.get_mut(&key).filter(|_| known) {
        existing.active_at = Instant::now();
        return true;
    }
    insert(&mut started, path, id, metadata, None, 0);
    true
}

fn is_current(path: &Path, metadata: &std::fs::Metadata) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|current| {
        crate::agent_file_copy::revision(&current) == crate::agent_file_copy::revision(metadata)
    })
}

/// Called only after the opened staging file passed the attempt and file checks.
/// A late writer must not replace the record of a newer offset-zero opener.
pub(super) fn progress(
    path: &Path,
    id: Uuid,
    metadata: &std::fs::Metadata,
    offset: u64,
    data: &[u8],
) -> bool {
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    let key = identity_path(path);
    if !is_current(path, metadata) || started.get(&key).is_some_and(|a| a.id != id) {
        return false;
    }
    let (hasher, hashed_len) = match started.get_mut(&key) {
        Some(existing)
            if existing.hashed_len == offset
                && existing
                    .hashed_len
                    .checked_add(data.len() as u64)
                    .is_some_and(|end| end == metadata.len()) =>
        {
            if let Some(mut hasher) = existing.hasher.take() {
                hasher.update(data);
                (Some(hasher), metadata.len())
            } else {
                (None, 0)
            }
        }
        _ => (None, 0),
    };
    insert(&mut started, path, id, metadata, hasher, hashed_len);
    true
}

/// Returns the incrementally hashed whole-file digest when every byte of the current staging
/// inode was observed in order by this attempt; otherwise `None` so publication hashes from disk.
pub(super) fn digest(path: &Path, id: Uuid, metadata: &std::fs::Metadata) -> Option<String> {
    let started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    if !is_current(path, metadata) {
        return None;
    }
    let revision = crate::agent_file_copy::revision(metadata);
    let attempt = started.get(&identity_path(path))?;
    if attempt.id != id || attempt.revision != revision || attempt.hashed_len != metadata.len() {
        return None;
    }
    attempt
        .hasher
        .as_ref()
        .map(|hasher| format!("{:x}", hasher.clone().finalize()))
}

fn insert(
    started: &mut HashMap<PathBuf, Started>,
    path: &Path,
    id: Uuid,
    metadata: &std::fs::Metadata,
    hasher: Option<Sha256>,
    hashed_len: u64,
) {
    if !started.contains_key(&identity_path(path)) && started.len() >= CAP {
        if let Some(oldest) = started
            .iter()
            .min_by_key(|(_, a)| a.active_at)
            .map(|(path, _)| path.clone())
        {
            started.remove(&oldest);
        }
    }
    started.insert(
        identity_path(path),
        Started {
            id,
            revision: crate::agent_file_copy::revision(metadata),
            active_at: Instant::now(),
            hasher,
            hashed_len,
        },
    );
}

pub(super) fn forget(path: &Path, id: Option<Uuid>) {
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(id) = id {
        // Publication removes the staging name, so its parent alias need not resolve now.
        // IDs are unique per attempt; do not remove a newer attempt at the same path.
        started.retain(|_, attempt| attempt.id != id);
    } else {
        started.remove(&identity_path(path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_established_attempt_keeps_its_identity_after_a_long_pause() {
        use crate::local::WriteKernelFileRequest;
        use crate::machine_files::StateGuard;
        let dir = crate::test_support::TestTempDir::new("upload-attempt-age");
        let target = dir.join("incoming/nested/file.bin");
        let first = WriteKernelFileRequest {
            upload_id: Uuid::new_v4(),
            path: target.display().to_string(),
            offset: 0,
            data_base64: "YWJj".into(),
            total_size: 6,
            sha256: None,
            overwrite: false,
        };
        super::super::write(&first, &StateGuard::default()).unwrap();
        let staging = super::super::partial_of(&target);
        STARTED
            .lock()
            .unwrap()
            .get_mut(&identity_path(&staging))
            .unwrap()
            .active_at = Instant::now()
            .checked_sub(super::super::TURN_WAIT + std::time::Duration::from_secs(1))
            .unwrap();
        std::fs::remove_dir_all(dir.join("incoming")).unwrap();
        let later = WriteKernelFileRequest {
            offset: 3,
            data_base64: "ZGVm".into(),
            ..first
        };
        let error = super::super::write(&later, &StateGuard::default()).unwrap_err();
        let crate::error::DaemonError::MachineRequest { code, .. } = error else {
            panic!("a machine file error")
        };
        assert_eq!(
            code, "file_destination_missing",
            "time does not turn an established attempt into a new one"
        );
        assert!(!target.exists());
    }
}
