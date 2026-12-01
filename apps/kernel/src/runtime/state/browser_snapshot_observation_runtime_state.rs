//! MP-08 / MP-10 / MP-11: fresh browser observations preserve document-bound action authority.
use crate::error::DaemonError;
use crate::session::EnvironmentLifecycle;
use crate::transport::room_browser_controller::{
    RoomBrowserControllerCommand, RoomBrowserControllerResult,
};

use super::browser_controller_runtime_state::environment_runtime_error;
use super::room_browser_controller::controller_route_error;
use super::KernelRuntimeState;

impl KernelRuntimeState {
    pub(crate) async fn capture_browser_environment_snapshot(
        &self,
        session_id: &str,
        tab_id: &str,
    ) -> Result<
        crate::runtime::browser_controller_snapshot::RoomBrowserStructuredSnapshot,
        DaemonError,
    > {
        let environment = self
            .room_environment_snapshot(session_id)
            .map_err(|error| environment_runtime_error("browser_controller.snapshot", error))?;
        if matches!(
            environment.lifecycle,
            EnvironmentLifecycle::Stopped
                | EnvironmentLifecycle::Stopping
                | EnvironmentLifecycle::Failed
        ) {
            return Err(controller_route_error(
                "browser_unavailable: explicit Room start required",
            ));
        }
        // MP-08 / MP-11: reject an unknown tab before probing the controller.
        self.room_environment_controller_tab_binding(session_id, tab_id)
            .map_err(|error| environment_runtime_error("browser_controller.snapshot", error))?;
        // Native address-bar navigation changes the document outside kernel actions.
        // Observe it through the existing bound-worker route before minting fresh
        // references. Old action references retain their document revision fence.
        let environment = self
            .reconcile_browser_controller_environment(session_id)
            .await?;
        let binding = self
            .room_environment_controller_tab_binding(session_id, tab_id)
            .map_err(|error| environment_runtime_error("browser_controller.snapshot", error))?;
        let RoomBrowserControllerResult::Snapshot {
            snapshot: Some(controller_snapshot),
        } = self
            .room_browser_controller_command(
                session_id,
                RoomBrowserControllerCommand::Snapshot {
                    target_id: binding.runtime_target_id.clone(),
                    document_id: binding.document_id.clone(),
                },
            )
            .await?
        else {
            return Err(controller_route_error(
                "browser controller did not return a snapshot",
            ));
        };
        controller_snapshot
            .validate(&binding.runtime_target_id, &binding.document_id)
            .map_err(|message| controller_route_error(&message))?;
        let references = self
            .register_room_environment_element_references(
                session_id,
                tab_id,
                environment.runtime_generation,
                binding.document_revision,
                controller_snapshot.controller_node_refs(),
            )
            .map_err(|error| environment_runtime_error("browser_controller.snapshot", error))?;
        controller_snapshot
            .into_room_snapshot(
                session_id.to_string(),
                environment.environment_id,
                environment.runtime_generation,
                tab_id.to_string(),
                binding.document_revision,
                &references,
            )
            .map_err(|message| DaemonError::LocalTransport {
                operation: "browser_controller.snapshot",
                message,
            })
    }
}

impl KernelRuntimeState {
    pub(crate) async fn capture_room_page_display_binding(
        &self,
        snapshot: &crate::runtime::browser_controller_snapshot::RoomBrowserStructuredSnapshot,
    ) -> Result<crate::local::RoomEnvironmentTabDisplayBinding, DaemonError> {
        let room = &snapshot.session_id;
        let tab = &snapshot.tab_id;
        let before = self
            .room_environment_snapshot(room)
            .map_err(|_| controller_route_error("Room page binding is unavailable"))?;
        let target = self
            .room_environment_controller_tab_binding(room, tab)
            .map_err(|_| controller_route_error("Room page Tab is unavailable"))?;
        if before.environment_id != snapshot.environment_id
            || before.runtime_generation != snapshot.runtime_generation
            || target.document_revision != snapshot.document_revision
        {
            return Err(controller_route_error(
                "Room page snapshot changed before measurement",
            ));
        }
        let RoomBrowserControllerResult::PageDisplay { display } = self
            .room_browser_controller_command(
                room,
                RoomBrowserControllerCommand::PageDisplay {
                    target_id: target.runtime_target_id.clone(),
                    document_id: target.document_id.clone(),
                    viewport: before.viewport.clone(),
                },
            )
            .await?
        else {
            return Err(controller_route_error(
                "Room browser did not return a measured page binding",
            ));
        };
        let now = self
            .room_environment_snapshot(room)
            .map_err(|_| controller_route_error("Room page binding ended during measurement"))?;
        let current = self
            .room_environment_controller_tab_binding(room, tab)
            .map_err(|_| controller_route_error("Room page Tab ended during measurement"))?;
        if now.environment_id != before.environment_id
            || now.runtime_generation != before.runtime_generation
            || now.viewport.revision != before.viewport.revision
            || current.document_revision != target.document_revision
            || current.document_id != target.document_id
            || display.target_id != target.runtime_target_id
            || display.document_id != target.document_id
            || display.browser_generation != snapshot.browser_generation
            || display.css_width == 0
            || display.css_height == 0
            || display.content_rect.width == 0
            || display.content_rect.height == 0
            || display
                .content_rect
                .x
                .checked_add(display.content_rect.width)
                .is_none_or(|right| right > now.viewport.desktop_pixel_width)
            || display
                .content_rect
                .y
                .checked_add(display.content_rect.height)
                .is_none_or(|bottom| bottom > now.viewport.desktop_pixel_height)
            || display
                .css_width
                .checked_mul(now.viewport.device_scale_factor)
                != Some(display.content_rect.width)
            || display
                .css_height
                .checked_mul(now.viewport.device_scale_factor)
                != Some(display.content_rect.height)
        {
            return Err(controller_route_error(
                "Room page binding changed during measurement",
            ));
        }
        Ok(crate::local::RoomEnvironmentTabDisplayBinding {
            environment_id: now.environment_id,
            runtime_generation: now.runtime_generation,
            viewport_revision: now.viewport.revision,
            document_revision: current.document_revision,
            browser_generation: display.browser_generation,
            document_id: display.document_id,
            css_width: display.css_width,
            css_height: display.css_height,
            content_rect: display.content_rect,
        })
    }
}
