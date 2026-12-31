// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08/MP-11 F4: the enrolled owner and the `local` owner are one person in a room that was
//! made before enrollment. Nothing is rewritten: the caller keeps its authenticated identity and
//! the stored owners and members keep theirs. The config projection supplies the shared room-member identity rule.
use super::*;
use crate::session::RuntimeSession;

impl KernelRuntimeOwnedState {
    /// The identity a room owned by `room_owner_user_id` stores for `user_id`: `local` when
    /// `user_id` is the enrolled owner and the room predates enrollment, otherwise `user_id`.
    /// This is the one rule; the other methods apply it.
    pub fn room_member_user_id_in(&self, room_owner_user_id: &str, user_id: &str) -> String {
        self.config_projection
            .room_member_user_id_in(room_owner_user_id, user_id)
    }

    /// Takes the session store's read lock: never call it while holding that lock, pass the
    /// room owner to the `_in` variants instead.
    pub fn room_member_user_id(&self, session_id: &str, user_id: &str) -> String {
        match self.session_store.session_owner_user_id(session_id) {
            Some(room_owner) => self.room_member_user_id_in(&room_owner, user_id),
            None => user_id.to_string(),
        }
    }

    /// Whether `user_id` is the owner `resource_owner_user_id` of a resource in a room owned by
    /// `room_owner_user_id`: the same identity, or the enrolled owner and a `local` resource of
    /// a pre-enrollment room.
    pub fn acts_for_owner_in(
        &self,
        room_owner_user_id: &str,
        user_id: &str,
        resource_owner_user_id: &str,
    ) -> bool {
        user_id == resource_owner_user_id
            || self.room_member_user_id_in(room_owner_user_id, user_id) == resource_owner_user_id
    }

    /// `acts_for_owner_in` for a room looked up by id; same lock rule as `room_member_user_id`.
    pub fn acts_for_owner(
        &self,
        session_id: &str,
        user_id: &str,
        resource_owner_user_id: &str,
    ) -> bool {
        user_id == resource_owner_user_id
            || self.room_member_user_id(session_id, user_id) == resource_owner_user_id
    }

    pub fn is_room_member(&self, session: &RuntimeSession, user_id: &str) -> bool {
        session.has_member(&self.room_member_user_id_in(session.owner_user_id(), user_id))
    }

    /// The room's prompt rule for `user_id` and an agent owned by `agent_owner_user_id`.
    pub fn can_prompt_agent_owned_by(
        &self,
        session: &RuntimeSession,
        user_id: &str,
        agent_owner_user_id: &str,
    ) -> bool {
        user_id == agent_owner_user_id
            || session.can_prompt_agent_owned_by(
                &self.room_member_user_id_in(session.owner_user_id(), user_id),
                agent_owner_user_id,
            )
    }

    /// The room's trace rule for `user_id` and an agent owned by `agent_owner_user_id`: their own
    /// agents, and everyone's with Transparent or Full collaboration.
    pub fn can_view_agent_trace_owned_by(
        &self,
        session: &RuntimeSession,
        user_id: &str,
        agent_owner_user_id: &str,
    ) -> bool {
        self.acts_for_owner_in(session.owner_user_id(), user_id, agent_owner_user_id)
            || session
                .collaboration_level_for_user(
                    &self.room_member_user_id_in(session.owner_user_id(), user_id),
                )
                .is_some_and(|level| level.can_view_agent_trace())
    }
}

impl KernelRuntimeState {
    pub fn room_member_user_id(&self, session_id: &str, user_id: &str) -> String {
        self.owned.room_member_user_id(session_id, user_id)
    }

    pub fn room_member_user_id_in(&self, room_owner_user_id: &str, user_id: &str) -> String {
        self.owned
            .room_member_user_id_in(room_owner_user_id, user_id)
    }

    pub fn acts_for_owner(
        &self,
        session_id: &str,
        user_id: &str,
        resource_owner_user_id: &str,
    ) -> bool {
        self.owned
            .acts_for_owner(session_id, user_id, resource_owner_user_id)
    }

    pub fn is_room_member(&self, session: &RuntimeSession, user_id: &str) -> bool {
        self.owned.is_room_member(session, user_id)
    }

    /// Whether `user_id` is the owner of `session`: the stored owner, or the enrolled owner of a
    /// room made before enrollment.
    pub fn acts_for_room_owner(&self, session: &RuntimeSession, user_id: &str) -> bool {
        self.owned
            .acts_for_owner_in(session.owner_user_id(), user_id, session.owner_user_id())
    }

    /// Whether two owner ids name one owner: the same id, or this kernel's enrolled owner and the
    /// `local` owner of what was made before enrollment.
    pub fn same_owner(&self, owner: &str, other: &str) -> bool {
        owner == other
            || self.room_member_user_id_in(crate::session::DEFAULT_LOCAL_USER_ID, owner)
                == self.room_member_user_id_in(crate::session::DEFAULT_LOCAL_USER_ID, other)
    }

    /// All owner user ids equated with `owner` by `same_owner`: `owner` itself, plus
    /// `local` or this kernel's enrolled owner when `same_owner` maps them together.
    pub fn same_owner_ids(&self, owner: &str) -> Vec<String> {
        let mut owners = vec![owner.to_owned()];
        let enrolled = self
            .owned
            .config_projection
            .snapshot()
            .owner_user_id()
            .map(str::to_owned);
        if let Some(enrolled) = enrolled.filter(|id| !id.is_empty()) {
            let local = crate::session::DEFAULT_LOCAL_USER_ID;
            if owner == local && enrolled != local {
                owners.push(enrolled);
            } else if owner == enrolled && owner != local {
                owners.push(local.to_owned());
            }
        }
        owners
    }

    /// The identity `user_id` acts with in `session_id`: the room's stored owner when both name
    /// one owner (`local` and the enrolled owner), otherwise `user_id` itself.
    pub fn owner_identity_in(&self, session_id: &str, user_id: &str) -> String {
        match self.owned.session_store.session_owner_user_id(session_id) {
            Some(room_owner) if self.same_owner(&room_owner, user_id) => room_owner,
            _ => user_id.to_string(),
        }
    }

    /// Whether `user_id` is this kernel's owner: `local`, or the owner it was enrolled for.
    pub fn acts_for_kernel_owner(&self, user_id: &str) -> bool {
        self.owned
            .config_projection
            .is_the_kernel_owners_login(user_id)
    }

    pub fn can_prompt_agent_owned_by(
        &self,
        session: &RuntimeSession,
        user_id: &str,
        agent_owner_user_id: &str,
    ) -> bool {
        self.owned
            .can_prompt_agent_owned_by(session, user_id, agent_owner_user_id)
    }

    pub fn can_view_agent_trace_owned_by(
        &self,
        session: &RuntimeSession,
        user_id: &str,
        agent_owner_user_id: &str,
    ) -> bool {
        self.owned
            .can_view_agent_trace_owned_by(session, user_id, agent_owner_user_id)
    }

    /// A provider run carries no session scope of its own; it belongs to the room it ran in.
    pub fn provider_run_session_id(&self, provider_run_id: &str) -> Option<String> {
        match self.owned.provider_run_projection.get(provider_run_id) {
            Some(run) => Some(run.session_id().to_owned()),
            None => self
                .owned
                .provider_store
                .get_run(provider_run_id)
                .ok()
                .map(|run| run.session_id().to_owned()),
        }
    }
}
