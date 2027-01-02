// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

impl RuntimeSession {
    /// Prompt, workflow, attachment and provider updates can progress during
    /// a Room save. Install only the changes made by this writer.
    pub(in crate::session) fn apply_room_update(&mut self, before: &Self, next: Self) {
        if next.status != before.status {
            self.transition_to(next.status);
        }
        self.last_used_at_ms = self.last_used_at_ms.max(next.last_used_at_ms);
        macro_rules! install {
            ($($field:ident),*) => {
                $(if before.$field != next.$field {
                    self.$field = next.$field;
                })*
            };
        }
        install!(
            alias,
            pinned,
            pinned_at_ms,
            members,
            invites,
            assistant,
            workspace_links,
            workspace_live_sync_mode,
            external_provider_imports,
            metaagent_tasks,
            queued_metaagent_tasks
        );
        if before.trigger_deliveries != next.trigger_deliveries {
            let resent: std::collections::BTreeSet<&str> = self
                .trigger_deliveries
                .iter()
                .filter(|delivery| delivery.state() == TriggerDeliveryState::Resent)
                .map(TriggerDelivery::prompt_id)
                .collect();
            let mut merged = next.trigger_deliveries;
            for delivery in &mut merged {
                if delivery.state() == TriggerDeliveryState::NotConfirmed
                    && resent.contains(delivery.prompt_id())
                {
                    delivery.set_state(TriggerDeliveryState::Resent);
                }
            }
            self.trigger_deliveries = merged;
        }
        if next.agent_triggers != before.agent_triggers {
            self.agent_triggers
                .install_update(&before.agent_triggers, next.agent_triggers);
        }
        if !Arc::ptr_eq(
            &before.agent_output_read_state,
            &next.agent_output_read_state,
        ) {
            if Arc::ptr_eq(
                &before.agent_output_read_state,
                &self.agent_output_read_state,
            ) {
                self.agent_output_read_state = next.agent_output_read_state;
                return;
            }
            // Output produced during the save must still be unread.
            let live = Arc::make_mut(&mut self.agent_output_read_state);
            for (id, read) in next.agent_output_read_state.iter() {
                if before.agent_output_read_state.get(id) != Some(read) {
                    if let Some(current) = live.get_mut(id) {
                        current
                            .seen_sequences_by_user
                            .clone_from(&read.seen_sequences_by_user);
                        current
                            .seen_unsequenced_by_user
                            .clone_from(&read.seen_unsequenced_by_user);
                    }
                }
            }
        }
    }
}
