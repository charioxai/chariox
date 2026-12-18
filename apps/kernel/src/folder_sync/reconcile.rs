//! Pure deterministic three-way reconciliation between local state, a peer's manifest, and the
//! last agreed baseline with that peer.
use std::collections::{BTreeMap, BTreeSet};

use super::scan::validate_rel_path;
use super::state::{conflict_copy_path, BaselineEntry, FolderSyncEntryRecord};
use crate::transport::relay_peer::FolderSyncManifestEntry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SyncAction {
    /// Fast local rename (no bytes transferred) when peer renamed a file whose local baseline matches.
    LocalRename {
        from_rel: String,
        to_rel: String,
        remote: FolderSyncManifestEntry,
    },
    /// Pull remote file bytes into `rel_path` (atomic staged replace) and converge baseline,
    /// validating destination still matches `expected_local_sha256` at publication time.
    PullFile {
        rel_path: String,
        expected_local_sha256: Option<String>,
        remote: FolderSyncManifestEntry,
    },
    /// Delete local file (TOCTOU-checked against `expected_local_sha256`) and converge tombstone.
    DeleteLocal {
        rel_path: String,
        expected_local_sha256: Option<String>,
        remote: FolderSyncManifestEntry,
    },
    /// True concurrent-edit conflict where remote wins `rel_path`: copy local file to
    /// `conflict_rel_path` first, then pull remote into `rel_path`.
    ConflictSaveLocalThenPull {
        rel_path: String,
        conflict_rel_path: String,
        local: FolderSyncEntryRecord,
        remote: FolderSyncManifestEntry,
    },
    /// True concurrent-edit conflict where local wins `rel_path`: pull remote's losing version
    /// directly into `conflict_rel_path` while keeping local at `rel_path`.
    ConflictPullRemoteAsCopy {
        rel_path: String,
        conflict_rel_path: String,
        local: FolderSyncEntryRecord,
        remote: FolderSyncManifestEntry,
    },
    /// Already identical on both sides; just advance baseline without touching disk.
    ConvergeBaseline {
        rel_path: String,
        baseline: BaselineEntry,
    },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ReconcilePlan {
    pub actions: Vec<SyncAction>,
    /// True when this machine has local changes or conflict copies that the peer should pull.
    pub notify_peer: bool,
}

pub(crate) fn plan_reconcile(
    local_machine: &str,
    peer_machine: &str,
    local_entries: &BTreeMap<String, FolderSyncEntryRecord>,
    remote_entries: &[FolderSyncManifestEntry],
    baseline: &BTreeMap<String, BaselineEntry>,
) -> ReconcilePlan {
    let mut remote_map = BTreeMap::new();
    for entry in remote_entries {
        if validate_rel_path(&entry.rel_path).is_ok() {
            remote_map.insert(entry.rel_path.clone(), entry);
        }
    }

    let mut all_paths = BTreeSet::new();
    for key in local_entries.keys() {
        all_paths.insert(key.clone());
    }
    for key in remote_map.keys() {
        all_paths.insert(key.clone());
    }

    let mut plan = ReconcilePlan::default();
    let mut consumed_rename_sources = BTreeSet::new();

    // First pass: detect clean remote renames so we emit `LocalRename` instead of Delete + Pull.
    for (rel_path, rem) in &remote_map {
        if rem.deleted {
            continue;
        }
        let Some(old_rel) = rem.renamed_from.as_deref() else {
            continue;
        };
        if validate_rel_path(old_rel).is_err() || old_rel == rel_path {
            continue;
        }
        let local_target_absent = local_entries
            .get(rel_path)
            .map(|e| e.deleted)
            .unwrap_or(true);
        let remote_old_deleted = remote_map.get(old_rel).map(|e| e.deleted).unwrap_or(false);
        // If the peer renamed a file whose exact SHA-256 matches our local file at `old_rel`,
        // the peer provably held our latest bytes before renaming (even if our baseline lagged).
        let local_old_matches = local_entries.get(old_rel).is_some_and(|loc_old| {
            !loc_old.deleted && loc_old.sha256.is_some() && loc_old.sha256 == rem.sha256
        });
        if local_target_absent && remote_old_deleted && local_old_matches {
            consumed_rename_sources.insert(old_rel.to_owned());
            consumed_rename_sources.insert(rel_path.clone());
            plan.actions.push(SyncAction::LocalRename {
                from_rel: old_rel.to_owned(),
                to_rel: rel_path.clone(),
                remote: (*rem).clone(),
            });
        }
    }

    for rel_path in all_paths {
        if consumed_rename_sources.contains(&rel_path) {
            continue;
        }
        let loc = local_entries.get(&rel_path);
        let rem = remote_map.get(&rel_path).copied();
        let base = baseline.get(&rel_path);

        if same_state(loc, rem) {
            let converged = converged_baseline(loc, rem);
            if base != Some(&converged) {
                plan.actions.push(SyncAction::ConvergeBaseline {
                    rel_path,
                    baseline: converged,
                });
            }
            continue;
        }

        // Causal delete proof: if remote deleted the exact SHA-256 we currently hold, remote
        // already synced our latest bytes before deleting (even if our baseline lagged).
        if let (Some(local), Some(remote)) = (loc, rem) {
            if !local.deleted
                && remote.deleted
                && remote.deleted_sha256.is_some()
                && remote.deleted_sha256 == local.sha256
            {
                plan.actions.push(SyncAction::DeleteLocal {
                    rel_path,
                    expected_local_sha256: local.sha256.clone(),
                    remote: remote.clone(),
                });
                continue;
            }
            // Causal edit proof: if one side's current content is a strict ancestor of the
            // other's, the descendant already synced those bytes before editing — fast-forward
            // cleanly instead of raising a false conflict when a peer's baseline lagged.
            if !local.deleted && !remote.deleted {
                let remote_descends_from_local = local
                    .sha256
                    .as_ref()
                    .is_some_and(|sha| remote.ancestor_sha256s.contains(sha));
                let local_descends_from_remote = remote
                    .sha256
                    .as_ref()
                    .is_some_and(|sha| local.ancestor_sha256s.contains(sha));
                if remote_descends_from_local && !local_descends_from_remote {
                    plan.actions.push(SyncAction::PullFile {
                        rel_path,
                        expected_local_sha256: local.sha256.clone(),
                        remote: remote.clone(),
                    });
                    continue;
                }
                if local_descends_from_remote && !remote_descends_from_local {
                    plan.notify_peer = true;
                    continue;
                }
            }
        }

        let loc_changed = changed_from_base_local(loc, base);
        let rem_changed = changed_from_base_remote(rem, base);

        match (loc_changed, rem_changed) {
            (false, false) => {
                // Both match baseline, yet states differ only if one side lacks a tombstone entry.
                let converged = converged_baseline(loc, rem);
                plan.actions.push(SyncAction::ConvergeBaseline {
                    rel_path,
                    baseline: converged,
                });
            }
            (true, false) => {
                // Only local changed since baseline: peer needs to pull from us.
                plan.notify_peer = true;
            }
            (false, true) => {
                // Only remote changed since baseline: apply remote cleanly.
                if let Some(remote) = rem {
                    if remote.deleted {
                        if loc.is_some_and(|l| !l.deleted) {
                            plan.actions.push(SyncAction::DeleteLocal {
                                rel_path,
                                expected_local_sha256: loc.and_then(|l| l.sha256.clone()),
                                remote: remote.clone(),
                            });
                        } else {
                            plan.actions.push(SyncAction::ConvergeBaseline {
                                rel_path,
                                baseline: BaselineEntry {
                                    sha256: None,
                                    deleted: true,
                                    rev_clock: remote.rev_clock,
                                },
                            });
                        }
                    } else {
                        plan.actions.push(SyncAction::PullFile {
                            rel_path,
                            expected_local_sha256: loc
                                .filter(|l| !l.deleted)
                                .and_then(|l| l.sha256.clone()),
                            remote: remote.clone(),
                        });
                    }
                }
            }
            (true, true) => {
                // Both sides diverged offline from baseline! Never silently lose data.
                let loc_live = loc.filter(|l| !l.deleted);
                let rem_live = rem.filter(|r| !r.deleted);
                match (loc_live, rem_live) {
                    (Some(local), Some(remote)) => {
                        // Deterministic tie-breaker: higher (modified_ms, sha256) keeps `rel_path`,
                        // ensuring both machines choose the EXACT same winner & conflict filename.
                        let remote_wins = remote_wins_tiebreak(local, remote);
                        if remote_wins {
                            let loser_machine = if local.last_writer.is_empty() {
                                local_machine
                            } else {
                                &local.last_writer
                            };
                            let conflict_rel =
                                conflict_copy_path(&rel_path, loser_machine, local.modified_ms);
                            plan.actions.push(SyncAction::ConflictSaveLocalThenPull {
                                rel_path,
                                conflict_rel_path: conflict_rel,
                                local: local.clone(),
                                remote: remote.clone(),
                            });
                            plan.notify_peer = true;
                        } else {
                            let loser_machine = if remote.last_writer.is_empty() {
                                peer_machine
                            } else {
                                &remote.last_writer
                            };
                            let conflict_rel =
                                conflict_copy_path(&rel_path, loser_machine, remote.modified_ms);
                            plan.actions.push(SyncAction::ConflictPullRemoteAsCopy {
                                rel_path,
                                conflict_rel_path: conflict_rel,
                                local: local.clone(),
                                remote: remote.clone(),
                            });
                            plan.notify_peer = true;
                        }
                    }
                    (None, Some(remote)) => {
                        // Edit vs. delete: local deleted, remote edited -> resurrect remote's edit!
                        plan.actions.push(SyncAction::PullFile {
                            rel_path,
                            expected_local_sha256: None,
                            remote: remote.clone(),
                        });
                    }
                    (Some(_local), None) => {
                        // Edit vs. delete: local edited, remote deleted an older version ->
                        // preserve local edit and notify peer so it pulls our surviving file back.
                        plan.notify_peer = true;
                    }
                    (None, None) => {
                        let rev_clock = loc
                            .map(|l| l.rev_clock)
                            .unwrap_or(0)
                            .max(rem.map(|r| r.rev_clock).unwrap_or(0));
                        plan.actions.push(SyncAction::ConvergeBaseline {
                            rel_path,
                            baseline: BaselineEntry {
                                sha256: None,
                                deleted: true,
                                rev_clock,
                            },
                        });
                    }
                }
            }
        }
    }

    // Order execution so descendant deletions prune emptied directories (or removed files) before
    // any rename or pull creates a file/directory at the same path.
    plan.actions.sort_by(|a, b| {
        let rank = |action: &SyncAction| -> u8 {
            match action {
                SyncAction::DeleteLocal { .. } => 0,
                SyncAction::LocalRename { .. } => 1,
                SyncAction::PullFile { .. }
                | SyncAction::ConflictSaveLocalThenPull { .. }
                | SyncAction::ConflictPullRemoteAsCopy { .. } => 2,
                SyncAction::ConvergeBaseline { .. } => 3,
            }
        };
        let ra = rank(a);
        let rb = rank(b);
        if ra != rb {
            return ra.cmp(&rb);
        }
        if let (
            SyncAction::DeleteLocal { rel_path: pa, .. },
            SyncAction::DeleteLocal { rel_path: pb, .. },
        ) = (a, b)
        {
            // Deepest paths first so parent directories empty before sibling/parent replacements.
            return pb.len().cmp(&pa.len()).then_with(|| pa.cmp(pb));
        }
        std::cmp::Ordering::Equal
    });

    plan
}

fn remote_wins_tiebreak(local: &FolderSyncEntryRecord, remote: &FolderSyncManifestEntry) -> bool {
    let loc_key = (local.modified_ms, local.sha256.as_deref().unwrap_or(""));
    let rem_key = (remote.modified_ms, remote.sha256.as_deref().unwrap_or(""));
    rem_key > loc_key
}

fn same_state(
    local: Option<&FolderSyncEntryRecord>,
    remote: Option<&FolderSyncManifestEntry>,
) -> bool {
    let loc_deleted = local.map(|e| e.deleted).unwrap_or(true);
    let rem_deleted = remote.map(|e| e.deleted).unwrap_or(true);
    if loc_deleted && rem_deleted {
        return true;
    }
    if loc_deleted != rem_deleted {
        return false;
    }
    local.and_then(|e| e.sha256.as_deref()) == remote.and_then(|e| e.sha256.as_deref())
}

fn changed_from_base_local(
    local: Option<&FolderSyncEntryRecord>,
    base: Option<&BaselineEntry>,
) -> bool {
    match (local, base) {
        (None, None) => false,
        (Some(loc), None) => !loc.deleted,
        (None, Some(b)) => !b.deleted,
        (Some(loc), Some(b)) => {
            if loc.deleted != b.deleted {
                true
            } else if loc.deleted {
                false
            } else {
                loc.sha256 != b.sha256
            }
        }
    }
}

fn changed_from_base_remote(
    remote: Option<&FolderSyncManifestEntry>,
    base: Option<&BaselineEntry>,
) -> bool {
    match (remote, base) {
        (None, None) => false,
        (Some(rem), None) => !rem.deleted,
        (None, Some(b)) => !b.deleted,
        (Some(rem), Some(b)) => {
            if rem.deleted != b.deleted {
                true
            } else if rem.deleted {
                false
            } else {
                rem.sha256 != b.sha256
            }
        }
    }
}

fn converged_baseline(
    local: Option<&FolderSyncEntryRecord>,
    remote: Option<&FolderSyncManifestEntry>,
) -> BaselineEntry {
    let deleted =
        local.map(|e| e.deleted).unwrap_or(true) && remote.map(|e| e.deleted).unwrap_or(true);
    let sha256 = if deleted {
        None
    } else {
        local
            .and_then(|e| e.sha256.clone())
            .or_else(|| remote.and_then(|e| e.sha256.clone()))
    };
    let rev_clock = local
        .map(|e| e.rev_clock)
        .unwrap_or(0)
        .max(remote.map(|e| e.rev_clock).unwrap_or(0));
    BaselineEntry {
        sha256,
        deleted,
        rev_clock,
    }
}
