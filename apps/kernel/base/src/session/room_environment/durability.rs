// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::{
    EnvironmentActionState, EnvironmentActorKind, EnvironmentActorPresence, EnvironmentComponent,
    EnvironmentComponentHealthState, EnvironmentEventKind, EnvironmentLifecycle, RoomEnvironment,
};

impl RoomEnvironment {
    /// A kernel restart loses execution ownership, not the physical browser or its Tab identities.
    pub fn reconcile_after_kernel_restart(&mut self) {
        // Live client attachments end with the kernel process.
        for actor in self.actors.values_mut() {
            if actor.kind == EnvironmentActorKind::Human {
                actor.presence = EnvironmentActorPresence::Disconnected;
            }
        }
        if matches!(
            self.lifecycle,
            EnvironmentLifecycle::Stopped | EnvironmentLifecycle::Failed
        ) {
            return;
        }
        let was_starting = self.lifecycle == EnvironmentLifecycle::Starting;
        self.runtime_generation = self.runtime_generation.saturating_add(1);
        self.browser_controller_recovering = false;
        self.element_references.clear();
        self.clear_pointers();
        // MP-08/MP-10/MP-11: browser recovery can retain a human, but a kernel
        // restart has lost the View lease that made its owner visible.
        let interrupted = self.action_ledger.invalidate_runtime();
        for action_id in interrupted {
            self.emit_action_changed(&action_id, EnvironmentActionState::Failed);
        }
        self.emit(EnvironmentEventKind::InputOwnershipChanged);
        if was_starting {
            // Row 2413: a kernel restart in the middle of an unfinished start never
            // leaves the Room wedged in Starting or Degraded with "starting" components.
            self.lifecycle = EnvironmentLifecycle::Failed;
            self.emit(EnvironmentEventKind::RuntimeInvalidated);
            self.emit(EnvironmentEventKind::LifecycleChanged {
                lifecycle: self.lifecycle,
            });
            self.update_component_health(
                EnvironmentComponent::BrowserController,
                EnvironmentComponentHealthState::Unavailable,
                Some("kernel_restarted"),
            );
            self.update_component_health(
                EnvironmentComponent::Browser,
                EnvironmentComponentHealthState::Unavailable,
                Some("kernel_restarted"),
            );
            return;
        }
        self.lifecycle = EnvironmentLifecycle::Degraded;
        self.emit(EnvironmentEventKind::RuntimeInvalidated);
        self.emit(EnvironmentEventKind::LifecycleChanged {
            lifecycle: self.lifecycle,
        });
        self.update_component_health(
            EnvironmentComponent::BrowserController,
            EnvironmentComponentHealthState::Starting,
            Some("kernel_restarted"),
        );
        self.update_component_health(
            EnvironmentComponent::Browser,
            EnvironmentComponentHealthState::Starting,
            None,
        );
    }
}

// InputTarget has a tagged wire representation, so it cannot be a JSON object key.
pub mod target_map {
    use super::super::InputTarget;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<InputTarget, String>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        map.iter().collect::<Vec<_>>().serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<InputTarget, String>, D::Error> {
        let entries = Vec::<(InputTarget, String)>::deserialize(deserializer)?;
        let count = entries.len();
        let map: BTreeMap<_, _> = entries.into_iter().collect();
        if map.len() != count {
            return Err(serde::de::Error::custom("duplicate input target"));
        }
        Ok(map)
    }
}
