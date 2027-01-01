// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

impl SessionService {
    pub(in crate::session) fn stage_room<T>(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut Self) -> Result<Option<T>, DaemonError>,
    ) -> Result<Option<(RuntimeSession, RuntimeSession, T)>, DaemonError> {
        self.ensure_resident_session(id)?;
        let before = self.get_session(id)?;
        let result = change(self);
        // No other reader has seen the candidate. Keep the original in the
        // live index even if the operation failed part way through.
        let next = std::mem::replace(
            self.store
                .get_mut(id)
                .expect("Room update preserves identity"),
            before.clone(),
        );
        let Some(result) = result? else {
            return Ok(None);
        };
        if before.alias() != next.alias() {
            if let Some(alias) = next.alias() {
                self.store.pending_aliases.insert(
                    id.to_owned(),
                    (next.workspace_id().to_owned(), alias.to_owned()),
                );
            }
        }
        Ok(Some((before, next, result)))
    }

    pub(in crate::session) fn finish_room(
        &mut self,
        before: &RuntimeSession,
        next: RuntimeSession,
        saved: bool,
    ) -> Result<(), DaemonError> {
        self.store.pending_aliases.remove(before.id());
        if saved {
            let current =
                self.store
                    .get_mut(before.id())
                    .ok_or_else(|| DaemonError::SessionNotFound {
                        session_id: before.id().to_owned(),
                    })?;
            current.apply_room_update(before, next);
        }
        Ok(())
    }

    pub(super) fn check_pending_alias(
        &self,
        workspace: &str,
        alias: &str,
    ) -> Result<(), DaemonError> {
        if let Some((id, _)) = self
            .store
            .pending_aliases
            .iter()
            .find(|(_, (w, a))| w == workspace && a == alias)
        {
            return Err(DaemonError::SessionAliasConflict {
                workspace_id: workspace.into(),
                alias: alias.into(),
                session_id: id.clone(),
            });
        }
        Ok(())
    }
}
