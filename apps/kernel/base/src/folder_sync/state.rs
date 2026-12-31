//! Durable folder-sync records stored outside synced folders, plus conflict-copy naming and
//! `StateGuard`-enforced root validation.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::local::{FolderSyncPeerSummary, FolderSyncState, FolderSyncSummary};
use crate::machine_files::{Machine, StateGuard};
use crate::transport::relay_peer::FolderSyncManifestEntry;

const CONFLICT_MARKER: &str = " (conflict, ";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSyncEntryRecord {
    pub rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub size: u64,
    pub modified_ms: u64,
    pub deleted: bool,
    pub rev_clock: u64,
    pub last_writer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ancestor_sha256s: Vec<String>,
}

pub const MAX_ANCESTOR_SHA256S: usize = 8;

pub fn push_ancestor_sha256(ancestors: &mut Vec<String>, sha: String) {
    if sha.is_empty() {
        return;
    }
    ancestors.retain(|existing| existing != &sha);
    ancestors.push(sha);
    if ancestors.len() > MAX_ANCESTOR_SHA256S {
        let drop_count = ancestors.len() - MAX_ANCESTOR_SHA256S;
        ancestors.drain(0..drop_count);
    }
}

impl FolderSyncEntryRecord {
    pub fn to_manifest_entry(&self) -> FolderSyncManifestEntry {
        FolderSyncManifestEntry {
            rel_path: self.rel_path.clone(),
            sha256: self.sha256.clone(),
            size: self.size,
            modified_ms: self.modified_ms,
            deleted: self.deleted,
            rev_clock: self.rev_clock,
            last_writer: self.last_writer.clone(),
            renamed_from: self.renamed_from.clone(),
            deleted_sha256: self.deleted_sha256.clone(),
            ancestor_sha256s: self.ancestor_sha256s.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub deleted: bool,
    pub rev_clock: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSyncPeerRecord {
    pub kernel_id: String,
    pub machine: String,
    pub remote_path: String,
    #[serde(default)]
    pub state: FolderSyncState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub baseline: BTreeMap<String, BaselineEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSyncRecord {
    pub sync_id: String,
    pub name: String,
    pub local_path: String,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub ignore_patterns: Vec<String>,
    #[serde(default)]
    pub peers: Vec<FolderSyncPeerRecord>,
    #[serde(default)]
    pub entries: BTreeMap<String, FolderSyncEntryRecord>,
    #[serde(default)]
    pub next_clock: u64,
    #[serde(default)]
    pub pending_files: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_ms: Option<u64>,
}

impl FolderSyncRecord {
    pub fn conflicts(&self) -> Vec<String> {
        self.entries
            .values()
            .filter(|entry| !entry.deleted && is_conflict_copy_path(&entry.rel_path))
            .map(|entry| entry.rel_path.clone())
            .collect()
    }

    pub fn summary(&self) -> FolderSyncSummary {
        let conflicts = self.conflicts();
        let state = if self.paused {
            FolderSyncState::Paused
        } else if !conflicts.is_empty() {
            FolderSyncState::Conflict
        } else if self
            .peers
            .iter()
            .any(|peer| peer.state == FolderSyncState::Syncing)
        {
            FolderSyncState::Syncing
        } else if self
            .peers
            .iter()
            .any(|peer| peer.state == FolderSyncState::Offline)
        {
            FolderSyncState::Offline
        } else if self
            .peers
            .iter()
            .any(|peer| peer.state == FolderSyncState::Paused)
        {
            FolderSyncState::Paused
        } else {
            FolderSyncState::Synced
        };

        let peers = self
            .peers
            .iter()
            .map(|peer| FolderSyncPeerSummary {
                machine: peer.machine.clone(),
                path: peer.remote_path.clone(),
                state: if self.paused {
                    FolderSyncState::Paused
                } else {
                    peer.state
                },
                last_synced_ms: peer.last_synced_ms,
                error: peer.error.clone(),
            })
            .collect::<Vec<_>>();

        FolderSyncSummary {
            sync_id: self.sync_id.clone(),
            name: self.name.clone(),
            path: self.local_path.clone(),
            state,
            paused: self.paused,
            machine_count: (1 + peers.len()) as u32,
            peers,
            conflicts,
            pending_files: self.pending_files,
            last_synced_ms: self.last_synced_ms,
        }
    }
}

/// Validates a folder path for sync: must be absolute (or `~/`), contain no `.`/`..`, must not
/// target or enclose kernel state or Vault (`StateGuard::check_replace`), and must not be a
/// symlink. Creates the directory if `create_if_missing` is true and it does not exist yet.
pub fn validate_sync_root(
    raw_path: &str,
    guard: &StateGuard,
    create_if_missing: bool,
) -> Result<PathBuf, String> {
    let absolute = Machine::absolute(raw_path)?;
    guard.check_replace(&absolute)?;

    match fs::symlink_metadata(&absolute) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "`{}` is a symbolic link; choose a real folder to sync",
                    absolute.display()
                ));
            }
            if !meta.is_dir() {
                return Err(format!(
                    "`{}` is not a folder; choose a folder to sync",
                    absolute.display()
                ));
            }
            let canonical = absolute
                .canonicalize()
                .map_err(|err| format!("cannot inspect `{}`: {err}", absolute.display()))?;
            guard.check_replace(&canonical)?;
            Ok(canonical)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound && create_if_missing => {
            // Walk up to the deepest existing ancestor to ensure we never traverse through a
            // symlinked ancestor into protected state.
            let mut ancestor = absolute.as_path();
            while let Some(parent) = ancestor.parent() {
                if fs::symlink_metadata(parent).is_ok() {
                    let canonical_parent = parent
                        .canonicalize()
                        .map_err(|e| format!("cannot inspect `{}`: {e}", parent.display()))?;
                    guard.check(&canonical_parent)?;
                    break;
                }
                ancestor = parent;
            }
            fs::create_dir_all(&absolute)
                .map_err(|e| format!("cannot create `{}`: {e}", absolute.display()))?;
            let canonical = absolute
                .canonicalize()
                .map_err(|e| format!("cannot inspect `{}`: {e}", absolute.display()))?;
            guard.check_replace(&canonical)?;
            Ok(canonical)
        }
        Err(err) => Err(format!("cannot open `{}`: {err}", absolute.display())),
    }
}

/// Returns true when `rel_path`'s filename matches the Chariox conflict-copy convention
/// `name (conflict, <machine>, <time>).ext`.
pub fn is_conflict_copy_path(rel_path: &str) -> bool {
    let file_name = Path::new(rel_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(rel_path);
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    if let Some(idx) = stem.find(CONFLICT_MARKER) {
        stem[idx + CONFLICT_MARKER.len()..].contains(')')
    } else {
        false
    }
}

/// Builds a deterministic, filesystem-safe conflict copy relative path:
/// `dir/name (conflict, <machine>, <YYYY-MM-DD HH-MM-SS>).ext`
/// (or without `.ext` if the file has no extension).
pub fn conflict_copy_path(rel_path: &str, machine_name: &str, modified_ms: u64) -> String {
    let path = Path::new(rel_path);
    let parent = path
        .parent()
        .and_then(|p| p.to_str())
        .filter(|p| !p.is_empty());
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(rel_path);

    let (stem, ext) = match file_name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
        _ => (file_name, None),
    };

    let clean_machine = sanitize_machine_label(machine_name);
    let stamp = format_utc_timestamp(modified_ms);
    let candidate = match ext {
        Some(ext) => format!("{stem} (conflict, {clean_machine}, {stamp}).{ext}"),
        None => format!("{stem} (conflict, {clean_machine}, {stamp})"),
    };
    match parent {
        Some(dir) => format!("{dir}/{candidate}"),
        None => candidate,
    }
}

fn sanitize_machine_label(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ' ' | '.') {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 32 {
            break;
        }
    }
    let trimmed = out.trim_matches(|c: char| c == ' ' || c == '.' || c == '-');
    if trimmed.is_empty() {
        "machine".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Formats epoch milliseconds as UTC `YYYY-MM-DD HH-MM-SS` (colon-free so it is portable across
/// macOS, Linux, and Windows filesystems).
fn format_utc_timestamp(epoch_ms: u64) -> String {
    let secs = (epoch_ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {hour:02}-{minute:02}-{second:02}")
}

/// Howard Hinnant's civil-from-days algorithm (UTC calendar date from days since 1970-01-01).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis() as u64
}

pub fn load_records(dir: &Path) -> Vec<FolderSyncRecord> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if let Ok(record) = serde_json::from_slice::<FolderSyncRecord>(&bytes) {
            out.push(record);
        }
    }
    out.sort_by(|a, b| a.sync_id.cmp(&b.sync_id));
    out
}

pub fn save_record(dir: &Path, record: &FolderSyncRecord) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|err| format!("cannot create folder-sync state dir: {err}"))?;
    let target = dir.join(format!("{}.json", record.sync_id));
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        record.sync_id,
        uuid::Uuid::new_v4().simple()
    ));
    let bytes = serde_json::to_vec_pretty(record)
        .map_err(|err| format!("cannot encode folder-sync state: {err}"))?;
    fs::write(&tmp, &bytes).map_err(|err| format!("cannot write folder-sync state: {err}"))?;
    fs::rename(&tmp, &target).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("cannot commit folder-sync state: {err}")
    })
}

pub fn delete_record(dir: &Path, sync_id: &str) {
    let target = dir.join(format!("{sync_id}.json"));
    let _ = fs::remove_file(target);
}
