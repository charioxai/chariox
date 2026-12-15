//! Safe local folder scanner: walks a synced folder without following symlinks or special files,
//! skips staging files and ignore patterns, computes SHA-256 digests, and detects 1-to-1 renames.
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use super::state::{now_ms, push_ancestor_sha256, FolderSyncEntryRecord, FolderSyncRecord};
use crate::machine_files::StateGuard;

const STAGING_PREFIX: &str = ".chariox-copy-";
pub(crate) const SYNC_STAGE_PREFIX: &str = ".chariox-sync-stage-";
const PARTIAL_SUFFIX: &str = ".chariox-partial";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiskFile {
    pub rel_path: String,
    pub sha256: String,
    pub size: u64,
    pub modified_ms: u64,
}

/// Walks `root` recursively without ever following symlinks, returning every regular file
/// relative to `root` using forward-slash separators.
pub(crate) fn scan_disk(
    root: &Path,
    guard: &StateGuard,
    ignore_patterns: &[String],
    cached_hashes: &mut HashMap<String, (u64, u64, String)>,
) -> Result<BTreeMap<String, DiskFile>, String> {
    guard.check_replace(root)?;
    let meta = fs::symlink_metadata(root)
        .map_err(|err| format!("cannot inspect synced folder `{}`: {err}", root.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!(
            "synced folder `{}` is no longer a real directory",
            root.display()
        ));
    }
    let mut files = BTreeMap::new();
    walk_dir(root, root, ignore_patterns, cached_hashes, &mut files)?;
    // Prune stale cache entries for deleted files.
    cached_hashes.retain(|rel, _| files.contains_key(rel));
    Ok(files)
}

fn walk_dir(
    root: &Path,
    current: &Path,
    ignore_patterns: &[String],
    cached_hashes: &mut HashMap<String, (u64, u64, String)>,
    out: &mut BTreeMap<String, DiskFile>,
) -> Result<(), String> {
    let entries = fs::read_dir(current)
        .map_err(|err| format!("cannot read `{}`: {err}", current.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with(STAGING_PREFIX)
            || name_str.starts_with(SYNC_STAGE_PREFIX)
            || name_str.ends_with(PARTIAL_SUFFIX)
        {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        // Never follow or sync symlinks or special files (FIFOs, sockets, devices).
        if meta.file_type().is_symlink() {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel_path = rel.to_string_lossy().replace('\\', "/");
        if is_ignored(&rel_path, name_str, ignore_patterns) {
            continue;
        }
        if meta.is_dir() {
            walk_dir(root, &path, ignore_patterns, cached_hashes, out)?;
        } else if meta.is_file() {
            let size = meta.len();
            let modified_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let sha256 = if let Some((c_size, c_mtime, c_sha)) = cached_hashes.get(&rel_path) {
                if *c_size == size && *c_mtime == modified_ms {
                    c_sha.clone()
                } else {
                    let digest = sha256_file(&path)?;
                    cached_hashes.insert(rel_path.clone(), (size, modified_ms, digest.clone()));
                    digest
                }
            } else {
                let digest = sha256_file(&path)?;
                cached_hashes.insert(rel_path.clone(), (size, modified_ms, digest.clone()));
                digest
            };
            out.insert(
                rel_path.clone(),
                DiskFile {
                    rel_path,
                    sha256,
                    size,
                    modified_ms,
                },
            );
        }
    }
    Ok(())
}

pub(crate) fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|err| format!("cannot read `{}`: {err}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|err| format!("cannot hash `{}`: {err}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub(crate) fn is_ignored(rel_path: &str, file_name: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|raw| {
        let pat = raw.trim().trim_matches('/');
        if pat.is_empty() {
            return false;
        }
        if let Some(suffix) = pat.strip_prefix('*') {
            file_name.ends_with(suffix) || rel_path.ends_with(suffix)
        } else {
            rel_path == pat
                || file_name == pat
                || rel_path.starts_with(&format!("{pat}/"))
                || rel_path.split('/').any(|seg| seg == pat)
        }
    })
}

/// Reconciles the current disk snapshot into `record.entries`, updating revision clocks, tombstones,
/// and 1-to-1 rename hints. Returns `true` if any entry changed.
pub(crate) fn apply_local_scan(
    record: &mut FolderSyncRecord,
    disk: &BTreeMap<String, DiskFile>,
    local_machine: &str,
) -> bool {
    let mut changed = false;
    let mut newly_added: Vec<(String, String, u64)> = Vec::new();
    let mut newly_deleted: Vec<(String, String, u64)> = Vec::new();
    let scan_ts = now_ms();

    // 1. Detect additions and content edits.
    for (rel_path, file) in disk {
        match record.entries.get_mut(rel_path) {
            Some(existing) if !existing.deleted => {
                if existing.sha256.as_deref() != Some(file.sha256.as_str()) {
                    if let Some(prev_sha) = existing.sha256.take() {
                        push_ancestor_sha256(&mut existing.ancestor_sha256s, prev_sha);
                    }
                    record.next_clock = record.next_clock.saturating_add(1);
                    existing.sha256 = Some(file.sha256.clone());
                    existing.size = file.size;
                    existing.modified_ms = file.modified_ms.max(scan_ts);
                    existing.rev_clock = record.next_clock;
                    existing.last_writer = local_machine.to_owned();
                    existing.renamed_from = None;
                    existing.deleted_sha256 = None;
                    changed = true;
                } else if existing.size != file.size {
                    existing.size = file.size;
                    existing.modified_ms = file.modified_ms;
                }
            }
            Some(existing) => {
                // Resurrected file (was tombstoned).
                record.next_clock = record.next_clock.saturating_add(1);
                existing.deleted = false;
                existing.sha256 = Some(file.sha256.clone());
                existing.size = file.size;
                existing.modified_ms = file.modified_ms.max(scan_ts);
                existing.rev_clock = record.next_clock;
                existing.last_writer = local_machine.to_owned();
                existing.renamed_from = None;
                existing.deleted_sha256 = None;
                existing.ancestor_sha256s.clear();
                newly_added.push((rel_path.clone(), file.sha256.clone(), file.size));
                changed = true;
            }
            None => {
                record.next_clock = record.next_clock.saturating_add(1);
                record.entries.insert(
                    rel_path.clone(),
                    FolderSyncEntryRecord {
                        rel_path: rel_path.clone(),
                        sha256: Some(file.sha256.clone()),
                        size: file.size,
                        modified_ms: file.modified_ms.max(scan_ts),
                        deleted: false,
                        rev_clock: record.next_clock,
                        last_writer: local_machine.to_owned(),
                        renamed_from: None,
                        deleted_sha256: None,
                        ancestor_sha256s: Vec::new(),
                    },
                );
                newly_added.push((rel_path.clone(), file.sha256.clone(), file.size));
                changed = true;
            }
        }
    }

    // 2. Detect deletions.
    let existing_keys = record.entries.keys().cloned().collect::<Vec<_>>();
    for rel_path in existing_keys {
        if disk.contains_key(&rel_path) {
            continue;
        }
        if let Some(existing) = record.entries.get_mut(&rel_path) {
            if !existing.deleted {
                let prev_sha = existing.sha256.clone();
                if let Some(old_sha) = prev_sha.clone() {
                    newly_deleted.push((rel_path.clone(), old_sha, existing.size));
                }
                record.next_clock = record.next_clock.saturating_add(1);
                existing.deleted = true;
                existing.sha256 = None;
                existing.deleted_sha256 = prev_sha;
                existing.ancestor_sha256s.clear();
                existing.size = 0;
                existing.modified_ms = scan_ts;
                existing.rev_clock = record.next_clock;
                existing.last_writer = local_machine.to_owned();
                existing.renamed_from = None;
                changed = true;
            }
        }
    }

    // 3. Unique 1-to-1 rename pairing within this scan delta.
    if !newly_added.is_empty() && !newly_deleted.is_empty() {
        let mut del_by_sig: HashMap<(String, u64), Vec<String>> = HashMap::new();
        for (path, sha, size) in newly_deleted {
            del_by_sig.entry((sha, size)).or_default().push(path);
        }
        let mut add_counts: HashMap<(String, u64), usize> = HashMap::new();
        for (_, sha, size) in &newly_added {
            *add_counts.entry((sha.clone(), *size)).or_insert(0) += 1;
        }
        for (new_path, sha, size) in newly_added {
            let key = (sha, size);
            if add_counts.get(&key) == Some(&1) {
                if let Some(old_paths) = del_by_sig.get(&key) {
                    if old_paths.len() == 1 {
                        if let Some(entry) = record.entries.get_mut(&new_path) {
                            entry.renamed_from = Some(old_paths[0].clone());
                        }
                    }
                }
            }
        }
    }

    changed
}

/// Validates a relative path received from a peer manifest: must be non-empty, relative, have no
/// `.`/`..`, no leading slash, no backslashes, and no staging filename components.
pub(crate) fn validate_rel_path(rel_path: &str) -> Result<(), String> {
    if rel_path.is_empty()
        || rel_path.starts_with('/')
        || rel_path.ends_with('/')
        || rel_path.contains('\\')
        || rel_path.contains('\0')
    {
        return Err(format!("invalid synced relative path `{rel_path}`"));
    }
    for segment in rel_path.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.starts_with(STAGING_PREFIX)
            || segment.ends_with(PARTIAL_SUFFIX)
        {
            return Err(format!("invalid synced relative path `{rel_path}`"));
        }
    }
    Ok(())
}
