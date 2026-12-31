// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3248: tracks stored records set aside during kernel startup so one
//! unreadable or unrecognized record never blocks the rest of the machine,
//! never gets deleted or overwritten by later checkpoints/tidying, fails
//! permissions closed, and surfaces one plain sentence on the affected Room.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;

/// Per-Room summary of records set aside during startup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoomSetAsideInfo {
    /// Count of damaged/unreadable records targeting this Room.
    pub damaged_count: usize,
    /// Count of unrecognized (newer-version) record kinds targeting this Room.
    pub unknown_count: usize,
    /// True when a damaged close/end/delete record hit this Room.
    pub missed_closure: bool,
    /// True when a damaged access/sharing/revocation/permission record hit this Room.
    pub missed_access_change: bool,
}

impl RoomSetAsideInfo {
    /// Plain-language sentence for the Room (no internal store/table/field names).
    /// Unknown record kinds from a newer version never produce an error sentence for the person.
    pub fn plain_notice(&self) -> Option<String> {
        if self.damaged_count == 0 {
            return None;
        }
        let singular = self.damaged_count == 1;
        let sentence = match (self.missed_access_change, self.missed_closure, singular) {
            (true, _, true) => {
                "One stored record about access or sharing for this Room could not be read, so extra access was kept closed and the stored data was left untouched on disk."
            }
            (true, _, false) => {
                "Some stored records about access or sharing for this Room could not be read, so extra access was kept closed and the stored data was left untouched on disk."
            }
            (false, true, true) => {
                "One stored record about closing or removing this Room could not be read, so extra access was kept closed and the stored data was left untouched on disk."
            }
            (false, true, false) => {
                "Some stored records about closing or removing this Room could not be read, so extra access was kept closed and the stored data was left untouched on disk."
            }
            (false, false, true) => {
                "One stored record for this Room could not be read, so its stored data was left untouched on disk."
            }
            (false, false, false) => {
                "Some stored records for this Room could not be read, so its stored data was left untouched on disk."
            }
        };
        Some(sentence.to_string())
    }
}

/// Snapshot of startup set-aside counts (store + kind -> count) and affected Rooms.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartupSetAsideSnapshot {
    pub damaged_total: usize,
    pub unknown_kind_total: usize,
    pub counts: BTreeMap<(String, String), usize>,
    pub affected_rooms: BTreeMap<String, RoomSetAsideInfo>,
}

impl StartupSetAsideSnapshot {
    pub fn total(&self) -> usize {
        self.damaged_total + self.unknown_kind_total
    }
}

#[derive(Debug, Default)]
struct StartupSetAsideInner {
    snapshot: StartupSetAsideSnapshot,
}

/// Shared, lock-free-checked state held on `DurableKernelStateStore`.
#[derive(Debug, Default)]
pub struct StartupSetAsideStore {
    any: AtomicBool,
    inner: RwLock<StartupSetAsideInner>,
}

impl StartupSetAsideStore {
    pub fn has_any(&self) -> bool {
        self.any.load(Ordering::Acquire)
    }

    pub fn reset(&self) {
        self.any.store(false, Ordering::Release);
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.snapshot = StartupSetAsideSnapshot::default();
    }

    pub fn is_room_affected(&self, session_id: &str) -> bool {
        if !self.has_any() {
            return false;
        }
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.snapshot.affected_rooms.contains_key(session_id)
    }

    pub fn record(
        &self,
        store: &str,
        kind: &str,
        room_id: Option<&str>,
        is_unknown_kind: bool,
        missed_closure: bool,
        missed_access_change: bool,
    ) {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let snap = &mut guard.snapshot;
        if is_unknown_kind {
            snap.unknown_kind_total += 1;
        } else {
            snap.damaged_total += 1;
        }
        *snap
            .counts
            .entry((store.to_string(), kind.to_string()))
            .or_insert(0) += 1;
        if let Some(room_id) = room_id.filter(|id| !id.trim().is_empty()) {
            let entry = snap.affected_rooms.entry(room_id.to_string()).or_default();
            if is_unknown_kind {
                entry.unknown_count += 1;
            } else {
                entry.damaged_count += 1;
            }
            entry.missed_closure |= missed_closure;
            entry.missed_access_change |= missed_access_change;
        }
        self.any.store(true, Ordering::Release);
    }

    pub fn snapshot(&self) -> StartupSetAsideSnapshot {
        if !self.has_any() {
            return StartupSetAsideSnapshot::default();
        }
        self.inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot
            .clone()
    }

    /// Logs store, kind, and count only (never Room names, Room IDs, or record text).
    pub fn log_summary(&self) {
        if !self.has_any() {
            return;
        }
        let snap = self.snapshot();
        let mut by_store: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
        for ((store, kind), count) in &snap.counts {
            by_store
                .entry(store.clone())
                .or_default()
                .insert(kind.clone(), *count);
        }
        crate::logging::warn_with_fields(
            "durable_state.startup_set_aside",
            "set aside unreadable or unrecognized stored records during startup",
            serde_json::json!({
                "total": snap.total(),
                "damaged": snap.damaged_total,
                "unknown_kind": snap.unknown_kind_total,
                "affected_rooms": snap.affected_rooms.len(),
                "counts": by_store,
            }),
        );
    }
}

/// Classifies whether a damaged durable event could represent a closure/deletion
/// or an access/sharing/permission/revocation change.
pub fn classify_durable_event_failure(kind: &str) -> (bool, bool) {
    let missed_closure = matches!(kind, "session.ended" | "session.deleted" | "agent.deleted");
    let missed_access_change = matches!(
        kind,
        "agent.mcp_revoked"
            | "agent.skill_revoked"
            | "agent.extension_revoked"
            | "agent.mcp_granted"
            | "agent.skill_granted"
            | "agent.extension_granted"
            | "agent.runtime_profile_updated"
            | "agent.updated"
            | "agent.created"
            | "agents.created"
            | "session.updated"
            | "sessions.updated"
            | "workflow.publication.materialized"
            | "workflow.publication.reconfigured"
    );
    (missed_closure, missed_access_change)
}

/// Classifies whether a damaged checkpoint or snapshot entity could carry closure/status
/// or access/sharing/permission state.
pub fn classify_checkpoint_entity_failure(entity_kind: &str) -> (bool, bool) {
    let missed_closure = matches!(entity_kind, "sessions" | "agents" | "projects");
    let missed_access_change = matches!(
        entity_kind,
        "sessions" | "agents" | "metaagent_event_subscriptions"
    );
    (missed_closure, missed_access_change)
}

/// Best-effort Room ID lookup for a durable event whose payload may be partially damaged.
pub fn extract_event_room_id(
    kind: &str,
    subject_id: Option<&str>,
    payload: Option<&serde_json::Value>,
) -> Option<String> {
    if let Some(payload) = payload {
        for candidate in [
            payload
                .get("session_id")
                .and_then(serde_json::Value::as_str),
            payload
                .get("session")
                .and_then(|s| s.get("id"))
                .and_then(serde_json::Value::as_str),
            payload
                .get("agent")
                .and_then(|a| a.get("session_id"))
                .and_then(serde_json::Value::as_str),
            payload
                .get("record")
                .and_then(|r| r.get("session_id"))
                .and_then(serde_json::Value::as_str),
        ] {
            if let Some(id) = candidate.filter(|id| !id.trim().is_empty()) {
                return Some(id.to_string());
            }
        }
    }
    if matches!(
        kind,
        "session.created"
            | "session.updated"
            | "session.ended"
            | "session.deleted"
            | "session.activity.updated"
            | "session.prompt_state.updated"
            | "workflow.publication.materialized"
            | "workflow.publication.reconfigured"
    ) {
        return subject_id
            .filter(|id| !id.trim().is_empty())
            .map(ToString::to_string);
    }
    None
}

/// Best-effort Room ID lookup for a checkpoint entity row.
pub fn extract_checkpoint_entity_room_id(
    entity_kind: &str,
    entity_id: Option<&str>,
    payload: Option<&serde_json::Value>,
) -> Option<String> {
    if let Some(payload) = payload {
        for candidate in [
            payload
                .get("session_id")
                .and_then(serde_json::Value::as_str),
            (entity_kind == "sessions")
                .then(|| payload.get("id").and_then(serde_json::Value::as_str))
                .flatten(),
        ] {
            if let Some(id) = candidate.filter(|id| !id.trim().is_empty()) {
                return Some(id.to_string());
            }
        }
    }
    if entity_kind == "sessions" {
        return entity_id
            .filter(|id| !id.trim().is_empty())
            .map(ToString::to_string);
    }
    None
}

/// Known entity kinds stored in checkpoint tables / snapshots.
pub fn is_known_checkpoint_entity_kind(kind: &str) -> bool {
    matches!(
        kind,
        "projects"
            | "sessions"
            | "prompt_private_states"
            | "ended_turns"
            | "agents"
            | "slices"
            | "slice_saved_states"
            | "slice_backups"
            | "pending_slice_backup_restores"
            | "pending_slice_backup_restore_acknowledgements"
            | "metaagent_event_records"
            | "metaagent_event_subscriptions"
    )
}

/// Event row read from `durable_state_events` in resilient startup mode: either a valid
/// decoded event or a damaged row whose `payload_json` could not be parsed as JSON.
#[derive(Debug, Clone)]
pub enum ResilientReplayEvent {
    Valid(super::DurableStateEvent),
    CorruptJson {
        sequence: u64,
        event_id: String,
        kind: String,
        subject_id: Option<String>,
    },
}

impl ResilientReplayEvent {
    pub fn sequence(&self) -> u64 {
        match self {
            Self::Valid(event) => event.sequence,
            Self::CorruptJson { sequence, .. } => *sequence,
        }
    }
}
