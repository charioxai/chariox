// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::Arc;

use super::CommandRouter;
use crate::error::DaemonError;
use crate::runtime::daemon_health_projection::DaemonHealthProjectionInput;
#[cfg(test)]
use crate::runtime::projection::DaemonHealthProjection;
use crate::runtime::room_list_control::projected_room_list_full_snapshot;
#[cfg(test)]
use crate::runtime::room_list_control::projected_room_list_snapshot;

impl CommandRouter {
    #[cfg(test)]
    pub(crate) async fn room_list_snapshot(
        &self,
        caller_user_id: &str,
        relay_caller: Option<&crate::runtime::command::KernelCaller>,
    ) -> Result<crate::local::RoomListSnapshot, DaemonError> {
        projected_room_list_snapshot(
            &self.runtime_state,
            &self.session_projection,
            &self.room_list_session_summaries,
            Arc::clone(&self.relay_state),
            self.config_projection.clone(),
            if relay_caller.is_none_or(|caller| self.relay_owner_directory_allowed(caller)) {
                self.remote_relay_inventory_projection.clone()
            } else {
                Default::default()
            },
            caller_user_id,
        )
        .await
    }

    /// Full untruncated catalog for live subscription diffing (Row 2994): prevents Rooms displaced
    /// out of the bounded recent snapshot from being announced in `removed_session_ids`.
    pub(crate) async fn room_list_full_snapshot(
        &self,
        caller_user_id: &str,
        relay_caller: Option<&crate::runtime::command::KernelCaller>,
    ) -> Result<crate::local::RoomListSnapshot, DaemonError> {
        projected_room_list_full_snapshot(
            &self.runtime_state,
            &self.session_projection,
            &self.room_list_session_summaries,
            Arc::clone(&self.relay_state),
            self.config_projection.clone(),
            if relay_caller.is_none_or(|caller| self.relay_owner_directory_allowed(caller)) {
                self.remote_relay_inventory_projection.clone()
            } else {
                Default::default()
            },
            caller_user_id,
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn daemon_health_projection(
        &self,
        last_event_id: u64,
    ) -> DaemonHealthProjection {
        self.daemon_health_cache
            .snapshot(self.daemon_health_projection_input(last_event_id))
            .await
    }

    pub(super) fn daemon_health_projection_input(
        &self,
        last_event_id: u64,
    ) -> DaemonHealthProjectionInput {
        DaemonHealthProjectionInput {
            last_event_id,
            request_metrics: self.request_metrics.clone(),
            session_runtime: self.session_runtime.clone(),
            agent_runtime: self.agent_runtime.clone(),
            workflow_runtime: self.workflow_runtime.clone(),
            provider_runtime_lanes: self.provider_runtime_lanes.clone(),
            capability_health: self.capability_health.clone(),
            session_projection: self.session_projection.clone(),
            agent_runtime_projection: self.agent_runtime_projection.clone(),
            provider_catalog_projection: self.provider_catalog_projection.clone(),
            provider_run_projection: self.provider_run_projection.clone(),
            transport_health: self.transport_health.clone(),
            terminal_health: self.terminal_health.clone(),
            workspace_coordinator: self.workspace_coordinator.clone(),
            runtime_state: self.runtime_state.clone(),
        }
    }
}
