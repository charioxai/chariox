// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3248: tracks stored records set aside during kernel startup so one
//! unreadable or unrecognized record never blocks the rest of the machine,
//! never gets deleted or overwritten by later checkpoints/tidying, fails
//! permissions closed, and surfaces one plain sentence on the affected Room.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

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

/// Exact Room access items stripped in memory by the startup fail-closed guard.
/// Storing only what the guard itself removed lets ordinary Room updates keep stored data intact
/// on disk without overwriting explicit member, invite, or publication changes made during the
/// session.
#[derive(Debug, Clone, Default)]
pub struct PreservedRoomAccess {
    pub owner_user_id: String,
    pub removed_members: Vec<serde_json::Value>,
    pub removed_invites: Vec<serde_json::Value>,
    pub removed_workflow_publications: Vec<serde_json::Value>,
    pub removed_workflow_publication_snapshots: BTreeMap<String, serde_json::Value>,
}

impl PreservedRoomAccess {
    fn is_empty(&self) -> bool {
        self.removed_members.is_empty()
            && self.removed_invites.is_empty()
            && self.removed_workflow_publications.is_empty()
            && self.removed_workflow_publication_snapshots.is_empty()
    }
}

/// Exact agent permissions stripped or overridden in memory by the startup fail-closed guard.
/// Storing only what the guard itself changed lets ordinary agent updates preserve stored rights
/// on disk without overwriting explicit grants, revocations, or permission-level changes.
#[derive(Debug, Clone, Default)]
pub struct PreservedAgentPermissions {
    pub removed_extension_grants: Vec<serde_json::Value>,
    /// `Some((original_value, guard_value))` only when the startup guard actually changed
    /// `permission_level_override`.
    pub permission_level_override: Option<(Option<serde_json::Value>, serde_json::Value)>,
    /// `true` only when the startup guard actually cleared `parent_limit_waived` from `true` to
    /// `false`.
    pub cleared_parent_limit_waived: bool,
}

impl PreservedAgentPermissions {
    fn is_empty(&self) -> bool {
        self.removed_extension_grants.is_empty()
            && self.permission_level_override.is_none()
            && !self.cleared_parent_limit_waived
    }
}

/// Commutative mutations to apply to preserved startup state only after a durable event commits
/// to SQLite (so a failed write never drops preserved entries).
#[derive(Debug, Default)]
pub struct PendingPreservedMutations {
    mutations: Vec<PreservedMutation>,
}

impl PendingPreservedMutations {
    pub fn is_empty(&self) -> bool {
        self.mutations.is_empty()
    }
}

#[derive(Debug)]
enum PreservedMutation {
    RemoveRoomMember {
        session_id: String,
        user_id: String,
    },
    ClearRoomRemovedMembers {
        session_id: String,
    },
    RemoveRoomInvite {
        session_id: String,
        invite_id: String,
    },
    RemoveRoomWorkflowPublication {
        session_id: String,
        publication_id: String,
    },
    ClearRoomRemovedWorkflowPublications {
        session_id: String,
    },
    RemoveAgentGrant {
        agent_id: String,
        kind: String,
        name: String,
    },
    ClearAgentPermissionLevelOverride {
        agent_id: String,
    },
    ClearAgentParentLimitWaived {
        agent_id: String,
    },
}

#[derive(Debug, Default)]
struct StartupSetAsideInner {
    snapshot: StartupSetAsideSnapshot,
    preserved_room_access: BTreeMap<String, PreservedRoomAccess>,
    preserved_agent_permissions: BTreeMap<String, PreservedAgentPermissions>,
    preserved_workflow_hot_entities: BTreeMap<String, BTreeSet<(String, String)>>,
    preserved_workflow_runs: BTreeMap<String, BTreeSet<String>>,
    preserved_delivery_receipts: BTreeMap<String, BTreeSet<String>>,
    preserved_room_environments: BTreeSet<String>,
    preserved_room_setups: BTreeSet<String>,
    closed_access_rooms: BTreeSet<String>,
}

thread_local! {
    static WRITER_SET_ASIDE: RefCell<Option<Arc<StartupSetAsideStore>>> = const { RefCell::new(None) };
}

pub(crate) struct WriterSetAsideGuard {
    previous: Option<Arc<StartupSetAsideStore>>,
}

impl Drop for WriterSetAsideGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        WRITER_SET_ASIDE.with(|slot| {
            *slot.borrow_mut() = previous;
        });
    }
}

pub(crate) fn bind_writer_store(store: Arc<StartupSetAsideStore>) -> WriterSetAsideGuard {
    let previous = WRITER_SET_ASIDE.with(|slot| slot.borrow_mut().replace(store));
    WriterSetAsideGuard { previous }
}

pub(crate) fn current_writer_has_any() -> bool {
    WRITER_SET_ASIDE.with(|slot| slot.borrow().as_ref().is_some_and(|store| store.has_any()))
}

pub(crate) fn current_writer_room_environment_is_preserved(session_id: &str) -> bool {
    WRITER_SET_ASIDE.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|store| store.is_room_environment_preserved(session_id))
    })
}

pub(crate) fn current_writer_room_setup_is_preserved(session_id: &str) -> bool {
    WRITER_SET_ASIDE.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|store| store.is_room_setup_preserved(session_id))
    })
}

pub(crate) fn current_writer_preserved_workflow_hot_entities(
    session_id: &str,
) -> Vec<(String, String)> {
    WRITER_SET_ASIDE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|store| store.preserved_workflow_hot_entities(session_id))
            .unwrap_or_default()
    })
}

pub(crate) fn current_writer_preserved_workflow_runs(session_id: &str) -> Vec<String> {
    WRITER_SET_ASIDE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|store| store.preserved_workflow_runs(session_id))
            .unwrap_or_default()
    })
}

pub(crate) fn current_writer_preserved_delivery_receipts(session_id: &str) -> Vec<String> {
    WRITER_SET_ASIDE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|store| store.preserved_delivery_receipts(session_id))
            .unwrap_or_default()
    })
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
        guard.preserved_workflow_hot_entities.clear();
        guard.preserved_workflow_runs.clear();
        guard.preserved_delivery_receipts.clear();
        guard.preserved_room_environments.clear();
        guard.preserved_room_setups.clear();
        guard.closed_access_rooms.clear();
    }

    pub fn record_closed_access_room(&self, session_id: &str) {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.closed_access_rooms.insert(session_id.to_string());
    }

    pub fn closed_access_rooms(&self) -> Vec<String> {
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.closed_access_rooms.iter().cloned().collect()
    }

    pub fn record_room_environment(&self, session_id: &str) {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .preserved_room_environments
            .insert(session_id.to_string());
        self.preserved.store(true, Ordering::Release);
    }

    pub fn is_room_environment_preserved(&self, session_id: &str) -> bool {
        if !self.has_preserved() {
            return false;
        }
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.preserved_room_environments.contains(session_id)
    }

    pub fn record_room_setup(&self, session_id: &str) {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.preserved_room_setups.insert(session_id.to_string());
        self.preserved.store(true, Ordering::Release);
    }

    pub fn is_room_setup_preserved(&self, session_id: &str) -> bool {
        if !self.has_preserved() {
            return false;
        }
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.preserved_room_setups.contains(session_id)
    }

    pub fn record_workflow_hot_entity(&self, session_id: &str, entity_kind: &str, entity_id: &str) {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .preserved_workflow_hot_entities
            .entry(session_id.to_string())
            .or_default()
            .insert((entity_kind.to_string(), entity_id.to_string()));
        self.preserved.store(true, Ordering::Release);
    }

    pub fn preserved_workflow_hot_entities(&self, session_id: &str) -> Vec<(String, String)> {
        if !self.has_preserved() {
            return Vec::new();
        }
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .preserved_workflow_hot_entities
            .get(session_id)
            .map(|keys| keys.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn record_workflow_run(&self, session_id: &str, run_id: &str) {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .preserved_workflow_runs
            .entry(session_id.to_string())
            .or_default()
            .insert(run_id.to_string());
        self.preserved.store(true, Ordering::Release);
    }

    pub fn preserved_workflow_runs(&self, session_id: &str) -> Vec<String> {
        if !self.has_preserved() {
            return Vec::new();
        }
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .preserved_workflow_runs
            .get(session_id)
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn record_delivery_receipt(&self, session_id: &str, delivery_id: &str) {
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .preserved_delivery_receipts
            .entry(session_id.to_string())
            .or_default()
            .insert(delivery_id.to_string());
        self.preserved.store(true, Ordering::Release);
    }

    pub fn preserved_delivery_receipts(&self, session_id: &str) -> Vec<String> {
        if !self.has_preserved() {
            return Vec::new();
        }
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .preserved_delivery_receipts
            .get(session_id)
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Records only the Room members, invites, and workflow publications that the startup guard
    /// actually removed when transitioning `before -> after`.
    pub fn record_preserved_room_access_diff(
        &self,
        before: &crate::session::RuntimeSession,
        after: &crate::session::RuntimeSession,
    ) {
        let (Ok(before_val), Ok(after_val)) =
            (serde_json::to_value(before), serde_json::to_value(after))
        else {
            return;
        };
        let removed_members = diff_json_array_by_key(
            before_val.get("members"),
            after_val.get("members"),
            member_key,
        );
        let removed_invites = diff_json_array_by_key(
            before_val.get("invites"),
            after_val.get("invites"),
            invite_key,
        );
        let removed_workflow_publications = diff_json_array_by_key(
            before_val.get("workflow_publications"),
            after_val.get("workflow_publications"),
            publication_key,
        );
        let after_snapshot_keys: std::collections::BTreeSet<&str> = after_val
            .get("workflow_publication_snapshots")
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flat_map(|map| map.keys().map(String::as_str))
            .collect();
        let removed_workflow_publication_snapshots: BTreeMap<String, serde_json::Value> =
            before_val
                .get("workflow_publication_snapshots")
                .and_then(serde_json::Value::as_object)
                .into_iter()
                .flat_map(|map| map.iter())
                .filter(|(key, _)| !after_snapshot_keys.contains(key.as_str()))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
        let preserved = PreservedRoomAccess {
            owner_user_id: before.owner_user_id().to_string(),
            removed_members,
            removed_invites,
            removed_workflow_publications,
            removed_workflow_publication_snapshots,
        };
        if preserved.is_empty() {
            return;
        }
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.preserved_room_access.get_mut(before.id()) {
            Some(existing) => {
                existing.owner_user_id = preserved.owner_user_id;
                merge_unique_by_key(
                    &mut existing.removed_members,
                    preserved.removed_members,
                    member_key,
                );
                merge_unique_by_key(
                    &mut existing.removed_invites,
                    preserved.removed_invites,
                    invite_key,
                );
                merge_unique_by_key(
                    &mut existing.removed_workflow_publications,
                    preserved.removed_workflow_publications,
                    publication_key,
                );
                for (pid, snap) in preserved.removed_workflow_publication_snapshots {
                    existing
                        .removed_workflow_publication_snapshots
                        .entry(pid)
                        .or_insert(snap);
                }
            }
            None => {
                guard
                    .preserved_room_access
                    .insert(before.id().to_string(), preserved);
            }
        }
        self.preserved.store(true, Ordering::Release);
    }

    /// Records only the agent extension grants and permission overrides that the startup guard
    /// actually removed or changed when transitioning `before -> after`.
    pub fn record_preserved_agent_permissions_diff(
        &self,
        before: &crate::agent::AgentInstance,
        after: &crate::agent::AgentInstance,
    ) {
        let (Ok(before_val), Ok(after_val)) =
            (serde_json::to_value(before), serde_json::to_value(after))
        else {
            return;
        };
        let removed_extension_grants = diff_json_array_by_key(
            before_val.get("extension_grants"),
            after_val.get("extension_grants"),
            grant_key,
        );
        let before_level = before_val
            .get("permission_level_override")
            .filter(|value| !value.is_null())
            .cloned();
        let after_level = after_val
            .get("permission_level_override")
            .filter(|value| !value.is_null())
            .cloned();
        let permission_level_override = if before_level != after_level {
            after_level.map(|guard_value| (before_level, guard_value))
        } else {
            None
        };
        let before_waived = before_val
            .get("parent_limit_waived")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let after_waived = after_val
            .get("parent_limit_waived")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let cleared_parent_limit_waived = before_waived && !after_waived;

        let preserved = PreservedAgentPermissions {
            removed_extension_grants,
            permission_level_override,
            cleared_parent_limit_waived,
        };
        if preserved.is_empty() {
            return;
        }
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .preserved_agent_permissions
            .insert(before.id().to_string(), preserved);
        self.preserved.store(true, Ordering::Release);
    }

    /// Clears preserved `permission_level_override` for an agent after an explicit setting change
    /// (including when the person explicitly chooses the same level the startup guard forced).
    pub fn note_explicit_agent_permission_level_change(&self, agent_id: &str) {
        if !self.has_preserved() {
            return;
        }
        self.commit_preserved_mutations(PendingPreservedMutations {
            mutations: vec![PreservedMutation::ClearAgentPermissionLevelOverride {
                agent_id: agent_id.to_string(),
            }],
        });
    }

    /// Clears preserved `parent_limit_waived` for an agent after an explicit parent-limit change.
    pub fn note_explicit_agent_parent_limit_waived_change(&self, agent_id: &str) {
        if !self.has_preserved() {
            return;
        }
        self.commit_preserved_mutations(PendingPreservedMutations {
            mutations: vec![PreservedMutation::ClearAgentParentLimitWaived {
                agent_id: agent_id.to_string(),
            }],
        });
    }

    /// Removes a member from a Room's startup-preserved set after an explicit member removal.
    pub fn note_explicit_room_member_removed(&self, session_id: &str, user_id: &str) {
        if !self.has_preserved() {
            return;
        }
        self.commit_preserved_mutations(PendingPreservedMutations {
            mutations: vec![PreservedMutation::RemoveRoomMember {
                session_id: session_id.to_string(),
                user_id: user_id.to_string(),
            }],
        });
    }

    /// Merges only startup-removed access/permission fields into the serialized disk payload of a
    /// Room or agent event while respecting explicit grants, revocations, permission-level changes,
    /// and member/invite/publication changes. Returns mutations to commit once SQLite accepts the
    /// write. No-op with a single atomic load on healthy startups.
    pub fn prepare_preserved_fields_for_durable_event(
        &self,
        kind: &str,
        payload: &mut serde_json::Value,
    ) -> PendingPreservedMutations {
        let mut pending = PendingPreservedMutations::default();
        if !self.has_preserved() {
            return pending;
        }
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match kind {
            "session.updated" => {
                let reason = payload
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let removed_user_id = payload
                    .get("removed_member_user_id")
                    .or_else(|| payload.get("member_user_id"))
                    .or_else(|| {
                        reason
                            .as_deref()
                            .is_some_and(is_member_removal_reason)
                            .then(|| payload.get("user_id"))
                            .flatten()
                    })
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let revoked_invite_id = payload
                    .get("invite_id")
                    .or_else(|| payload.get("invite_ref"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let removed_publication_id = payload
                    .get("publication_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                if let Some(session_obj) = payload
                    .get_mut("session")
                    .and_then(serde_json::Value::as_object_mut)
                {
                    merge_preserved_session_object(
                        session_obj,
                        &guard.preserved_room_access,
                        reason.as_deref(),
                        removed_user_id.as_deref(),
                        revoked_invite_id.as_deref(),
                        removed_publication_id.as_deref(),
                        &mut pending.mutations,
                    );
                }
            }
            "sessions.updated" => {
                let reason = payload
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                if let Some(sessions) = payload
                    .get_mut("sessions")
                    .and_then(serde_json::Value::as_array_mut)
                {
                    for item in sessions {
                        if let Some(session_obj) = item.as_object_mut() {
                            merge_preserved_session_object(
                                session_obj,
                                &guard.preserved_room_access,
                                reason.as_deref(),
                                None,
                                None,
                                None,
                                &mut pending.mutations,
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
                let revoked_grant = extract_revoked_grant_target(kind, payload);
                let explicit_permission_change = payload
                    .get("source")
                    .or_else(|| payload.get("reason"))
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(is_explicit_permission_level_reason);
                if let Some(agent_obj) = payload
                    .get_mut("agent")
                    .and_then(serde_json::Value::as_object_mut)
                {
                    merge_preserved_agent_object(
                        agent_obj,
                        &guard.preserved_agent_permissions,
                        revoked_grant.as_ref(),
                        explicit_permission_change,
                        &mut pending.mutations,
                    );
                }
            }
            _ => {}
        }
        pending
    }

    /// Commits mutations returned by `prepare_preserved_fields_for_durable_event` after the
    /// durable write succeeds.
    pub fn commit_preserved_mutations(&self, pending: PendingPreservedMutations) {
        if pending.mutations.is_empty() {
            return;
        }
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for mutation in pending.mutations {
            match mutation {
                PreservedMutation::RemoveRoomMember {
                    session_id,
                    user_id,
                } => {
                    if let Some(access) = guard.preserved_room_access.get_mut(&session_id) {
                        access
                            .removed_members
                            .retain(|item| member_key(item).as_deref() != Some(user_id.as_str()));
                        if access.is_empty() {
                            guard.preserved_room_access.remove(&session_id);
                        }
                    }
                }
                PreservedMutation::ClearRoomRemovedMembers { session_id } => {
                    if let Some(access) = guard.preserved_room_access.get_mut(&session_id) {
                        access.removed_members.clear();
                        if access.is_empty() {
                            guard.preserved_room_access.remove(&session_id);
                        }
                    }
                }
                PreservedMutation::RemoveRoomInvite {
                    session_id,
                    invite_id,
                } => {
                    if let Some(access) = guard.preserved_room_access.get_mut(&session_id) {
                        access
                            .removed_invites
                            .retain(|item| invite_key(item).as_deref() != Some(invite_id.as_str()));
                        if access.is_empty() {
                            guard.preserved_room_access.remove(&session_id);
                        }
                    }
                }
                PreservedMutation::RemoveRoomWorkflowPublication {
                    session_id,
                    publication_id,
                } => {
                    if let Some(access) = guard.preserved_room_access.get_mut(&session_id) {
                        access.removed_workflow_publications.retain(|item| {
                            publication_key(item).as_deref() != Some(publication_id.as_str())
                        });
                        access
                            .removed_workflow_publication_snapshots
                            .remove(&publication_id);
                        if access.is_empty() {
                            guard.preserved_room_access.remove(&session_id);
                        }
                    }
                }
                PreservedMutation::ClearRoomRemovedWorkflowPublications { session_id } => {
                    if let Some(access) = guard.preserved_room_access.get_mut(&session_id) {
                        access.removed_workflow_publications.clear();
                        access.removed_workflow_publication_snapshots.clear();
                        if access.is_empty() {
                            guard.preserved_room_access.remove(&session_id);
                        }
                    }
                }
                PreservedMutation::RemoveAgentGrant {
                    agent_id,
                    kind,
                    name,
                } => {
                    if let Some(perms) = guard.preserved_agent_permissions.get_mut(&agent_id) {
                        perms
                            .removed_extension_grants
                            .retain(|item| grant_key(item) != Some((kind.clone(), name.clone())));
                        if perms.is_empty() {
                            guard.preserved_agent_permissions.remove(&agent_id);
                        }
                    }
                }
                PreservedMutation::ClearAgentPermissionLevelOverride { agent_id } => {
                    if let Some(perms) = guard.preserved_agent_permissions.get_mut(&agent_id) {
                        perms.permission_level_override = None;
                        if perms.is_empty() {
                            guard.preserved_agent_permissions.remove(&agent_id);
                        }
                    }
                }
                PreservedMutation::ClearAgentParentLimitWaived { agent_id } => {
                    if let Some(perms) = guard.preserved_agent_permissions.get_mut(&agent_id) {
                        perms.cleared_parent_limit_waived = false;
                        if perms.is_empty() {
                            guard.preserved_agent_permissions.remove(&agent_id);
                        }
                    }
                }
            }
        }
        if guard.preserved_room_access.is_empty() && guard.preserved_agent_permissions.is_empty() {
            self.preserved.store(false, Ordering::Release);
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

fn member_key(value: &serde_json::Value) -> Option<String> {
    value
        .get("user_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

fn invite_key(value: &serde_json::Value) -> Option<String> {
    value
        .get("invite_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

fn publication_key(value: &serde_json::Value) -> Option<String> {
    value
        .get("id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

fn grant_key(value: &serde_json::Value) -> Option<(String, String)> {
    let kind = value
        .get("kind")
        .and_then(serde_json::Value::as_str)?
        .to_ascii_lowercase();
    let name = value
        .get("name")
        .and_then(serde_json::Value::as_str)?
        .to_string();
    Some((kind, name))
}

fn diff_json_array_by_key<K, F>(
    before: Option<&serde_json::Value>,
    after: Option<&serde_json::Value>,
    key_fn: F,
) -> Vec<serde_json::Value>
where
    K: Ord,
    F: Fn(&serde_json::Value) -> Option<K>,
{
    let Some(before_items) = before.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let after_keys: std::collections::BTreeSet<K> = after
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(&key_fn)
        .collect();
    before_items
        .iter()
        .filter(|item| match key_fn(item) {
            Some(key) => !after_keys.contains(&key),
            None => true,
        })
        .cloned()
        .collect()
}

fn merge_unique_by_key<K, F>(
    existing: &mut Vec<serde_json::Value>,
    incoming: Vec<serde_json::Value>,
    key_fn: F,
) where
    K: Ord,
    F: Fn(&serde_json::Value) -> Option<K>,
{
    let mut seen: std::collections::BTreeSet<K> = existing.iter().filter_map(&key_fn).collect();
    for item in incoming {
        match key_fn(&item) {
            Some(key) => {
                if seen.insert(key) {
                    existing.push(item);
                }
            }
            None => existing.push(item),
        }
    }
}

fn is_member_removal_reason(reason: &str) -> bool {
    matches!(
        reason,
        "member_removed" | "remove_member" | "members_updated" | "room_member_removed"
    )
}

fn is_publication_removal_reason(reason: &str) -> bool {
    matches!(
        reason,
        "workflow_publication_removed"
            | "workflow_publication_deleted"
            | "workflow_publication_disabled"
    )
}

fn is_explicit_permission_level_reason(reason: &str) -> bool {
    matches!(
        reason,
        "update_agent_config"
            | "permission_level_changed"
            | "permission_level_updated"
            | "settings_changed"
            | "parent_limit_waived_changed"
    )
}

fn extract_revoked_grant_target(
    kind: &str,
    payload: &serde_json::Value,
) -> Option<(String, String)> {
    let default_kind = match kind {
        "agent.mcp_revoked" => Some("mcp"),
        "agent.skill_revoked" => Some("skill"),
        "agent.extension_revoked" => None,
        _ => return None,
    };
    if let Some(cap) = payload
        .get("capability_name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|cap| !cap.is_empty())
    {
        if let Some((prefix, name)) = cap.split_once(':') {
            let prefix = prefix.trim().to_ascii_lowercase();
            let name = name.trim();
            if !prefix.is_empty() && !name.is_empty() {
                return Some((prefix, name.to_string()));
            }
        }
        if let Some(ext_kind) = default_kind {
            return Some((ext_kind.to_string(), cap.to_string()));
        }
    }
    if let Some(mcp) = payload
        .get("mcp")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        return Some(("mcp".to_string(), mcp.to_string()));
    }
    if let Some(skill) = payload
        .get("skill")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        return Some(("skill".to_string(), skill.to_string()));
    }
    if let Some(ext) = payload.get("extension") {
        if let Some(pair) = grant_key(ext) {
            return Some(pair);
        }
    }
    if let Some(pair) = grant_key(payload) {
        return Some(pair);
    }
    if let (Some(ext_kind), Some(name)) = (
        default_kind,
        payload
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty()),
    ) {
        return Some((ext_kind.to_string(), name.to_string()));
    }
    None
}

fn merge_preserved_session_object(
    session_obj: &mut serde_json::Map<String, serde_json::Value>,
    preserved: &BTreeMap<String, PreservedRoomAccess>,
    reason: Option<&str>,
    removed_user_id: Option<&str>,
    revoked_invite_id: Option<&str>,
    removed_publication_id: Option<&str>,
    mutations: &mut Vec<PreservedMutation>,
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

    // Members: merge only members removed by the startup guard; never clobber new members or
    // explicit removals.
    if !access.removed_members.is_empty() {
        let incoming_owner = session_obj
            .get("owner_user_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        if reason.is_some_and(is_member_removal_reason) && removed_user_id.is_none() {
            mutations.push(PreservedMutation::ClearRoomRemovedMembers {
                session_id: id.clone(),
            });
        } else {
            if let Some(uid) = removed_user_id {
                mutations.push(PreservedMutation::RemoveRoomMember {
                    session_id: id.clone(),
                    user_id: uid.to_string(),
                });
            }
            if let Some(new_owner) = incoming_owner
                .as_deref()
                .filter(|owner| *owner != access.owner_user_id)
            {
                mutations.push(PreservedMutation::RemoveRoomMember {
                    session_id: id.clone(),
                    user_id: new_owner.to_string(),
                });
            }
            let incoming_members = session_obj
                .entry("members".to_string())
                .or_insert_with(|| serde_json::Value::Array(Vec::new()));
            if let Some(items) = incoming_members.as_array_mut() {
                let incoming_keys: std::collections::BTreeSet<String> =
                    items.iter().filter_map(member_key).collect();
                for removed in &access.removed_members {
                    let Some(uid) = member_key(removed) else {
                        continue;
                    };
                    if removed_user_id == Some(uid.as_str())
                        || incoming_owner.as_deref() == Some(uid.as_str())
                    {
                        continue;
                    }
                    if incoming_keys.contains(&uid) {
                        mutations.push(PreservedMutation::RemoveRoomMember {
                            session_id: id.clone(),
                            user_id: uid,
                        });
                        continue;
                    }
                    items.push(removed.clone());
                }
            }
        }
    }

    // Invites: merge only startup-removed invites; incoming invites with the same invite_id
    // (e.g. revoked or incremented) always win.
    if !access.removed_invites.is_empty() {
        if let Some(iid) = revoked_invite_id {
            mutations.push(PreservedMutation::RemoveRoomInvite {
                session_id: id.clone(),
                invite_id: iid.to_string(),
            });
        }
        let existing_keys: std::collections::BTreeSet<String> = session_obj
            .get("invites")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(invite_key)
            .collect();
        let mut to_append = Vec::new();
        for removed in &access.removed_invites {
            let Some(iid) = invite_key(removed) else {
                continue;
            };
            if revoked_invite_id == Some(iid.as_str()) {
                continue;
            }
            if existing_keys.contains(&iid) {
                mutations.push(PreservedMutation::RemoveRoomInvite {
                    session_id: id.clone(),
                    invite_id: iid,
                });
                continue;
            }
            to_append.push(removed.clone());
        }
        if !to_append.is_empty() {
            let incoming_invites = session_obj
                .entry("invites".to_string())
                .or_insert_with(|| serde_json::Value::Array(Vec::new()));
            if let Some(items) = incoming_invites.as_array_mut() {
                items.extend(to_append);
            }
        }
    }

    // Workflow publications: merge only startup-removed publications; incoming publications with
    // the same id (e.g. disabled or updated) always win.
    if !access.removed_workflow_publications.is_empty() {
        if reason.is_some_and(is_publication_removal_reason) && removed_publication_id.is_none() {
            mutations.push(PreservedMutation::ClearRoomRemovedWorkflowPublications {
                session_id: id.clone(),
            });
        } else {
            if let Some(pid) = removed_publication_id {
                mutations.push(PreservedMutation::RemoveRoomWorkflowPublication {
                    session_id: id.clone(),
                    publication_id: pid.to_string(),
                });
            }
            let existing_keys: std::collections::BTreeSet<String> = session_obj
                .get("workflow_publications")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(publication_key)
                .collect();
            let mut to_append = Vec::new();
            for removed in &access.removed_workflow_publications {
                let Some(pid) = publication_key(removed) else {
                    continue;
                };
                if removed_publication_id == Some(pid.as_str()) {
                    continue;
                }
                if existing_keys.contains(&pid) {
                    mutations.push(PreservedMutation::RemoveRoomWorkflowPublication {
                        session_id: id.clone(),
                        publication_id: pid,
                    });
                    continue;
                }
                to_append.push(removed.clone());
            }
            if !to_append.is_empty() {
                let incoming_pubs = session_obj
                    .entry("workflow_publications".to_string())
                    .or_insert_with(|| serde_json::Value::Array(Vec::new()));
                if let Some(items) = incoming_pubs.as_array_mut() {
                    items.extend(to_append);
                }
            }
        }
    }

    // Workflow publication snapshots: mirror workflow_publications preservation so legacy
    // session.updated writes keep paired publication snapshots intact on disk.
    if !access.removed_workflow_publication_snapshots.is_empty() {
        if reason.is_some_and(is_publication_removal_reason) && removed_publication_id.is_none() {
            mutations.push(PreservedMutation::ClearRoomRemovedWorkflowPublications {
                session_id: id.clone(),
            });
        } else {
            let existing_keys: std::collections::BTreeSet<String> = session_obj
                .get("workflow_publication_snapshots")
                .and_then(serde_json::Value::as_object)
                .into_iter()
                .flat_map(|map| map.keys().cloned())
                .collect();
            let mut to_insert = Vec::new();
            for (pid, snap) in &access.removed_workflow_publication_snapshots {
                if removed_publication_id == Some(pid.as_str()) {
                    continue;
                }
                if existing_keys.contains(pid) {
                    mutations.push(PreservedMutation::RemoveRoomWorkflowPublication {
                        session_id: id.clone(),
                        publication_id: pid.clone(),
                    });
                    continue;
                }
                to_insert.push((pid.clone(), snap.clone()));
            }
            if !to_insert.is_empty() {
                let incoming_snaps = session_obj
                    .entry("workflow_publication_snapshots".to_string())
                    .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
                if let Some(map) = incoming_snaps.as_object_mut() {
                    for (pid, snap) in to_insert {
                        map.entry(pid).or_insert(snap);
                    }
                }
            }
        }
    }
}

fn merge_preserved_agent_object(
    agent_obj: &mut serde_json::Map<String, serde_json::Value>,
    preserved: &BTreeMap<String, PreservedAgentPermissions>,
    revoked_grant: Option<&(String, String)>,
    explicit_permission_change: bool,
    mutations: &mut Vec<PreservedMutation>,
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

    // Extension grants: merge ONLY grants removed by the startup guard. Untouched grants revoked
    // during the session stay absent, newly added grants stay present, and an explicit revoke of a
    // startup-hidden grant drops it from the preserved set too.
    if !perms.removed_extension_grants.is_empty() {
        if let Some((r_kind, r_name)) = revoked_grant {
            if perms
                .removed_extension_grants
                .iter()
                .any(|item| grant_key(item).as_ref() == Some(&(r_kind.clone(), r_name.clone())))
            {
                mutations.push(PreservedMutation::RemoveAgentGrant {
                    agent_id: id.clone(),
                    kind: r_kind.clone(),
                    name: r_name.clone(),
                });
            }
        }
        let existing_keys: std::collections::BTreeSet<(String, String)> = agent_obj
            .get("extension_grants")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(grant_key)
            .collect();
        let mut to_append = Vec::new();
        for removed in &perms.removed_extension_grants {
            let Some((kind, name)) = grant_key(removed) else {
                continue;
            };
            if revoked_grant == Some(&(kind.clone(), name.clone())) {
                continue;
            }
            if existing_keys.contains(&(kind.clone(), name.clone())) {
                mutations.push(PreservedMutation::RemoveAgentGrant {
                    agent_id: id.clone(),
                    kind,
                    name,
                });
                continue;
            }
            to_append.push(removed.clone());
        }
        if !to_append.is_empty() {
            let incoming_grants = agent_obj
                .entry("extension_grants".to_string())
                .or_insert_with(|| serde_json::Value::Array(Vec::new()));
            if let Some(items) = incoming_grants.as_array_mut() {
                items.extend(to_append);
            }
        }
    }

    // Permission level override: restore ONLY if the startup guard actually changed it and the
    // person has not changed it during the session.
    if let Some((orig_val, guard_val)) = &perms.permission_level_override {
        let incoming_val = agent_obj
            .get("permission_level_override")
            .filter(|value| !value.is_null());
        if explicit_permission_change || incoming_val != Some(guard_val) {
            mutations.push(PreservedMutation::ClearAgentPermissionLevelOverride {
                agent_id: id.clone(),
            });
        } else {
            match orig_val {
                Some(value) => {
                    agent_obj.insert("permission_level_override".to_string(), value.clone());
                }
                None => {
                    agent_obj.remove("permission_level_override");
                }
            }
        }
    }

    // Parent limit waiver: restore ONLY if the startup guard cleared it from true to false and
    // the person has not explicitly updated it during the session.
    if perms.cleared_parent_limit_waived {
        let incoming_waived = agent_obj
            .get("parent_limit_waived")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if explicit_permission_change || incoming_waived {
            mutations.push(PreservedMutation::ClearAgentParentLimitWaived {
                agent_id: id.clone(),
            });
        } else {
            agent_obj.insert(
                "parent_limit_waived".to_string(),
                serde_json::Value::Bool(true),
            );
        }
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
