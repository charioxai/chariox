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

#[derive(Debug, Clone)]
pub struct PreservedRoomAccess {
    pub members_json: serde_json::Value,
    pub invites_json: serde_json::Value,
    pub workflow_publications_json: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct PreservedAgentPermissions {
    pub extension_grants_json: serde_json::Value,
    pub permission_level_override_json: Option<serde_json::Value>,
    pub parent_limit_waived: bool,
}

#[derive(Debug, Default)]
struct StartupSetAsideInner {
    snapshot: StartupSetAsideSnapshot,
    preserved_room_access: BTreeMap<String, PreservedRoomAccess>,
    preserved_agent_permissions: BTreeMap<String, PreservedAgentPermissions>,
}

/// Shared, lock-free-checked state held on `DurableKernelStateStore`.
#[derive(Debug, Default)]
pub struct StartupSetAsideStore {
    /// True only when at least one damaged/unreadable record was set aside at startup.
    /// Unknown record kinds from a newer version never set this flag.
    damaged: AtomicBool,
    /// True when at least one unrecognized (newer-version) record kind was skipped at startup.
    unknown: AtomicBool,
    /// True when any in-memory fail-closed restriction needs preserved disk fields restored on write.
    preserved: AtomicBool,
    inner: RwLock<StartupSetAsideInner>,
}

impl StartupSetAsideStore {
    /// Returns true only when startup set aside at least one genuinely damaged/unreadable record.
    /// Unrecognized newer-version record kinds are counted and logged without pausing checkpoints
    /// or marking Rooms.
    pub fn has_any(&self) -> bool {
        self.damaged.load(Ordering::Acquire)
    }

    pub fn has_unknown(&self) -> bool {
        self.unknown.load(Ordering::Acquire)
    }

    pub fn has_preserved(&self) -> bool {
        self.preserved.load(Ordering::Acquire)
    }

    pub fn reset(&self) {
        self.damaged.store(false, Ordering::Release);
        self.unknown.store(false, Ordering::Release);
        self.preserved.store(false, Ordering::Release);
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.snapshot = StartupSetAsideSnapshot::default();
        guard.preserved_room_access.clear();
        guard.preserved_agent_permissions.clear();
    }

    /// Snapshots a Room's pre-restriction members, invites, and workflow publications before
    /// closing extra access in memory, so ordinary Room updates keep the stored fields untouched
    /// on disk until repaired.
    pub fn record_preserved_room_access(&self, session: &crate::session::RuntimeSession) {
        let Ok(value) = serde_json::to_value(session) else {
            return;
        };
        let members_json = value
            .get("members")
            .cloned()
            .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
        let invites_json = value
            .get("invites")
            .cloned()
            .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
        let workflow_publications_json = value
            .get("workflow_publications")
            .cloned()
            .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .preserved_room_access
            .entry(session.id().to_string())
            .or_insert(PreservedRoomAccess {
                members_json,
                invites_json,
                workflow_publications_json,
            });
        self.preserved.store(true, Ordering::Release);
    }

    /// Snapshots an agent's pre-restriction grants and permission overrides before restricting
    /// them in memory, so ordinary agent updates keep the stored fields untouched on disk.
    pub fn record_preserved_agent_permissions(&self, agent: &crate::agent::AgentInstance) {
        let Ok(value) = serde_json::to_value(agent) else {
            return;
        };
        let extension_grants_json = value
            .get("extension_grants")
            .cloned()
            .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
        let permission_level_override_json = value.get("permission_level_override").cloned();
        let parent_limit_waived = value
            .get("parent_limit_waived")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .preserved_agent_permissions
            .entry(agent.id().to_string())
            .or_insert(PreservedAgentPermissions {
                extension_grants_json,
                permission_level_override_json,
                parent_limit_waived,
            });
        self.preserved.store(true, Ordering::Release);
    }

    /// Restores pre-restriction access/permission fields into the serialized disk payload of an
    /// ordinary Room or agent update so in-memory fail-closed guards never strip stored data on
    /// disk. No-op with a single atomic load on healthy startups.
    pub fn restore_preserved_fields_for_durable_event(
        &self,
        kind: &str,
        payload: &mut serde_json::Value,
    ) {
        if !self.has_preserved() {
            return;
        }
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match kind {
            "session.updated" => {
                if let Some(session_obj) = payload
                    .get_mut("session")
                    .and_then(serde_json::Value::as_object_mut)
                {
                    restore_preserved_session_object(session_obj, &guard.preserved_room_access);
                }
            }
            "sessions.updated" => {
                if let Some(sessions) = payload
                    .get_mut("sessions")
                    .and_then(serde_json::Value::as_array_mut)
                {
                    for item in sessions {
                        if let Some(session_obj) = item.as_object_mut() {
                            restore_preserved_session_object(
                                session_obj,
                                &guard.preserved_room_access,
                            );
                        }
                    }
                }
            }
            "agent.updated"
            | "agent.runtime_profile_updated"
            | "agent.mcp_granted"
            | "agent.mcp_revoked"
            | "agent.skill_granted"
            | "agent.skill_revoked"
            | "agent.extension_granted"
            | "agent.extension_revoked" => {
                if let Some(agent_obj) = payload
                    .get_mut("agent")
                    .and_then(serde_json::Value::as_object_mut)
                {
                    restore_preserved_agent_object(agent_obj, &guard.preserved_agent_permissions);
                }
            }
            _ => {}
        }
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
        *snap
            .counts
            .entry((store.to_string(), kind.to_string()))
            .or_insert(0) += 1;
        if is_unknown_kind {
            snap.unknown_kind_total += 1;
            self.unknown.store(true, Ordering::Release);
            return;
        }
        snap.damaged_total += 1;
        if let Some(room_id) = room_id.filter(|id| !id.trim().is_empty()) {
            let entry = snap.affected_rooms.entry(room_id.to_string()).or_default();
            entry.damaged_count += 1;
            entry.missed_closure |= missed_closure;
            entry.missed_access_change |= missed_access_change;
        }
        self.damaged.store(true, Ordering::Release);
    }

    pub fn snapshot(&self) -> StartupSetAsideSnapshot {
        if !self.has_any() && !self.has_unknown() {
            return StartupSetAsideSnapshot::default();
        }
        self.inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot
            .clone()
    }

    /// Logs store, kind, count, and event-log size only (never Room names, Room IDs, agent names,
    /// or record text).
    pub fn log_summary_with_event_log_stats(
        &self,
        event_log_entries: u64,
        event_log_payload_bytes: u64,
        database_file_bytes: u64,
    ) {
        if !self.has_any() && !self.has_unknown() {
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
        if snap.damaged_total > 0 {
            crate::logging::warn_with_fields(
                "durable_state.startup_set_aside",
                format!(
                    "automatic checkpoints are paused because {} stored record{} could not be read at startup; the event log holds {} entries ({} payload bytes, database file {} bytes) and will keep growing until the damaged records are repaired",
                    snap.damaged_total,
                    if snap.damaged_total == 1 { "" } else { "s" },
                    event_log_entries,
                    event_log_payload_bytes,
                    database_file_bytes,
                ),
                serde_json::json!({
                    "checkpoints_paused": true,
                    "damaged_records": snap.damaged_total,
                    "unknown_kind_records": snap.unknown_kind_total,
                    "affected_rooms": snap.affected_rooms.len(),
                    "event_log_entries": event_log_entries,
                    "event_log_payload_bytes": event_log_payload_bytes,
                    "database_file_bytes": database_file_bytes,
                    "counts": by_store,
                }),
            );
        } else if snap.unknown_kind_total > 0 {
            crate::logging::info_with_fields(
                "durable_state.startup_set_aside",
                format!(
                    "skipped {} unrecognized stored record{} from a newer version during startup; checkpoints remain active",
                    snap.unknown_kind_total,
                    if snap.unknown_kind_total == 1 { "" } else { "s" },
                ),
                serde_json::json!({
                    "checkpoints_paused": false,
                    "unknown_kind_records": snap.unknown_kind_total,
                    "counts": by_store,
                }),
            );
        }
    }

    /// Logs store, kind, and count only (never Room names, Room IDs, or record text).
    pub fn log_summary(&self) {
        self.log_summary_with_event_log_stats(0, 0, 0);
    }
}

fn restore_preserved_session_object(
    session_obj: &mut serde_json::Map<String, serde_json::Value>,
    preserved: &BTreeMap<String, PreservedRoomAccess>,
) {
    let Some(id) = session_obj
        .get("id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
    else {
        return;
    };
    let Some(access) = preserved.get(&id) else {
        return;
    };
    session_obj.insert("members".to_string(), access.members_json.clone());
    if access
        .invites_json
        .as_array()
        .is_some_and(|items| !items.is_empty())
    {
        session_obj.insert("invites".to_string(), access.invites_json.clone());
    }
    if access
        .workflow_publications_json
        .as_array()
        .is_some_and(|items| !items.is_empty())
    {
        session_obj.insert(
            "workflow_publications".to_string(),
            access.workflow_publications_json.clone(),
        );
    }
}

fn restore_preserved_agent_object(
    agent_obj: &mut serde_json::Map<String, serde_json::Value>,
    preserved: &BTreeMap<String, PreservedAgentPermissions>,
) {
    let Some(id) = agent_obj
        .get("id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
    else {
        return;
    };
    let Some(perms) = preserved.get(&id) else {
        return;
    };
    if perms
        .extension_grants_json
        .as_array()
        .is_some_and(|items| !items.is_empty())
    {
        agent_obj.insert(
            "extension_grants".to_string(),
            perms.extension_grants_json.clone(),
        );
    }
    match &perms.permission_level_override_json {
        Some(value) => {
            agent_obj.insert("permission_level_override".to_string(), value.clone());
        }
        None => {
            agent_obj.remove("permission_level_override");
        }
    }
    if perms.parent_limit_waived {
        agent_obj.insert(
            "parent_limit_waived".to_string(),
            serde_json::Value::Bool(true),
        );
    } else {
        agent_obj.remove("parent_limit_waived");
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
