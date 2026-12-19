//! Popup regions use the same home-owned Room authority as Room browser tools.
use super::*;
use crate::session::RuntimeInteractionRoomBrowser;
use crate::transport::room_browser_controller::{
    RoomBrowserControllerCommand, RoomBrowserControllerResult, RoomPopupRegionCommand,
};

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::runtime::state) struct RoomPopupRegionRequest {
    pub environment_id: String,
    pub card_id: String,
    pub target: RequestPopupBrowserRegionArgs,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::runtime::state) struct RoomPopupRegionReply {
    pub view: RuntimeInteractionView,
    pub anchor_hidden: bool,
}

// Match the shared region engine: losing a Tab cannot manufacture a page-text or verification result.
fn popup_page_changed(
    previous: &RuntimeInteractionBrowserRegion,
    reason: &str,
) -> RegionObservation {
    if previous.verification.is_some() || previous.done_text.is_some() {
        RegionObservation::Unavailable {
            reason: reason.into(),
        }
    } else {
        RegionObservation::ConditionMet {
            reason: reason.into(),
        }
    }
}

impl KernelRuntimeState {
    pub(in crate::runtime) fn validate_room_popup_binding(
        &self,
        room: &str,
        binding: &RuntimeInteractionRoomBrowser,
    ) -> Result<(), DaemonError> {
        let environment = self
            .room_environment_snapshot(room)
            .map_err(|_| region_error("The bound Room browser is unavailable"))?;
        if binding.session_id != room
            || binding.environment_id != environment.environment_id
            || self.owned.slice_store.environment_slice(room).is_none()
            || !self.browser_controller_enabled_for_room(room)
        {
            return Err(region_error(
                "The popup does not match this Room's bound browser",
            ));
        }
        Ok(())
    }

    pub(in crate::runtime) async fn validate_room_popup_view(
        &self,
        room: &str,
        view: &RuntimeInteractionView,
    ) -> Result<(), DaemonError> {
        let Some(binding) = &view.room_browser else {
            return Ok(());
        };
        self.validate_room_popup_binding(room, binding)?;
        let snapshot = self
            .capture_browser_environment_snapshot(room, &view.browser_region.tab_id)
            .await?;
        self.validate_room_popup_binding(room, binding)?;
        if snapshot.environment_id != binding.environment_id {
            return Err(region_error(
                "The Room browser binding changed during popup admission",
            ));
        }
        let current = self
            .room_environment_controller_tab_binding(room, &view.browser_region.tab_id)
            .map_err(|_| region_error("The popup Tab is no longer in its bound Room"))?;
        let element = self
            .resolve_room_environment_element_reference(room, &view.browser_region.reference)
            .map_err(|_| region_error("The popup reference is no longer in its bound Room"))?;
        if element.tab_id != view.browser_region.tab_id
            || element.runtime_generation != snapshot.runtime_generation
            || element.document_revision != snapshot.document_revision
            || current.document_id != view.browser_region.document_id
            || snapshot.browser_generation != view.browser_region.generation
        {
            return Err(region_error(
                "The forwarded popup has a stale Room browser document or generation",
            ));
        }
        Ok(())
    }

    pub(in crate::runtime::state) async fn resolve_bound_room_popup_region(
        &self,
        room: &str,
        agent_id: &str,
        request: RoomPopupRegionRequest,
    ) -> Result<RoomPopupRegionReply, DaemonError> {
        let binding = RuntimeInteractionRoomBrowser {
            session_id: room.into(),
            environment_id: request.environment_id,
        };
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let session = self.owned.session_store.get_session(room)?;
        if agent.session_id() != room || !self.is_room_member(&session, agent.owner_user_id()) {
            return Err(region_error("Popup requester is not in this live Room"));
        }
        let observation = self
            .observe_bound_room_popup_region(
                &binding,
                &request.card_id,
                &request.target,
                None,
                false,
            )
            .await?;
        match observation {
            RegionObservation::Present {
                region,
                anchor_hidden,
            } => Ok(RoomPopupRegionReply {
                view: RuntimeInteractionView {
                    room_browser: Some(binding),
                    browser_region: *region,
                },
                anchor_hidden,
            }),
            RegionObservation::ConditionMet { .. } => Err(region_error(
                "The browser element is no longer current; inspect the page again",
            )),
            RegionObservation::Unavailable { reason } => Err(region_error(&reason)),
        }
    }

    pub(in crate::runtime::state) async fn resolve_room_popup_view(
        &self,
        run: Option<&crate::provider::RuntimeProviderRun>,
        room: &str,
        agent: &str,
        card_id: &str,
        environment_id: &str,
        target: &RequestPopupBrowserRegionArgs,
    ) -> Result<(RuntimeInteractionView, bool), DaemonError> {
        if let Some(run) = run {
            let current = self
                .owned
                .provider_store
                .get_tool_run_for_agent(run.session_id(), run.agent_instance_id().unwrap_or(""));
            if current.is_none_or(|current| current.id() != run.id()) {
                return Err(region_error(
                    "The Room popup requester run was replaced or ended",
                ));
            }
        }
        let request = RoomPopupRegionRequest {
            environment_id: environment_id.into(),
            card_id: card_id.into(),
            target: target.clone(),
        };
        let context = if let Some(run) = run {
            self.with_app_side_effect(|app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .leased_extension_invocation_context_for_runtime_provider_run(run)
            })
            .await
        } else {
            None
        };
        let reply = if let Some(context) = context {
            let config = self.with_app_side_effect(|app| app.config().clone()).await;
            let home = context.home_kernel_id.clone();
            let response = self
                .send_worker_home_runtime_request(
                    &config,
                    &home,
                    crate::transport::relay_peer::RelayPeerRequest::ForwardRoomBrowserRuntimeTool {
                        context,
                        call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall {
                            tool_name: crate::transport::runtime_tools::REQUEST_POPUP_TOOL.into(),
                            arguments: serde_json::to_value(request)
                                .map_err(|_| region_error("Invalid Room popup request"))?,
                        },
                    },
                    std::time::Duration::from_millis(config.relay_request_timeout_ms)
                        .max(std::time::Duration::from_secs(60)),
                )
                .await?;
            let crate::transport::relay_peer::RelayPeerResponse::RoomBrowserRuntimeToolHandled {
                result,
            } = response
            else {
                return Err(region_error(
                    "The home machine did not return its bound Room popup region",
                ));
            };
            if !result.0.ok {
                return Err(region_error(
                    "The home machine refused the bound Room popup region",
                ));
            }
            serde_json::from_value::<RoomPopupRegionReply>(result.0.payload).map_err(|_| {
                region_error("The home machine returned an invalid Room popup region")
            })?
        } else {
            // A worker must never silently reinterpret a missing home context as a local Room grant.
            let remote = run
                .and_then(|run| run.agent_instance_id())
                .and_then(|id| self.owned.agent_store.get_agent(id).ok())
                .is_some_and(|agent| agent.remote_execution().is_some());
            if remote
                || run.is_some_and(|run| {
                    self.owned
                        .provider_run_projection
                        .is_leased_provider_run(run.id())
                })
                || self.slice_kernel_id().is_some()
            {
                return Err(region_error(
                    "The leased popup has no current home Room authority",
                ));
            }
            self.resolve_bound_room_popup_region(room, agent, request)
                .await?
        };
        Ok((reply.view, reply.anchor_hidden))
    }

    pub(super) async fn observe_bound_room_popup_region(
        &self,
        authority: &RuntimeInteractionRoomBrowser,
        card_id: &str,
        target: &RequestPopupBrowserRegionArgs,
        previous: Option<&RuntimeInteractionBrowserRegion>,
        rebind: bool,
    ) -> Result<RegionObservation, DaemonError> {
        let room = &authority.session_id;
        self.validate_room_popup_binding(room, authority)?;
        let environment = self.reconcile_browser_controller_environment(room).await?;
        self.validate_room_popup_binding(room, authority)?;
        if previous.is_some_and(|previous| previous.tab_id != target.tab_id) {
            return Err(region_error(
                "The popup observation changed its retained Tab",
            ));
        }
        let tab = match (
            self.room_environment_controller_tab_binding(room, &target.tab_id),
            previous,
        ) {
            (Ok(tab), _) => tab,
            (Err(crate::session::EnvironmentError::UnknownTab { .. }), Some(previous)) => {
                return Ok(popup_page_changed(previous, "Browser tab closed"));
            }
            (Err(_), _) => {
                return Err(region_error(
                    "The popup Tab is not in its bound Room browser",
                ))
            }
        };
        let node_ref = if rebind {
            String::new()
        } else {
            let element = match self
                .resolve_room_environment_element_reference(room, &target.reference)
            {
                Ok(element) => element,
                Err(_) if previous.is_some() => {
                    return Ok(popup_page_changed(
                        previous.expect("retained card"),
                        "Browser document changed",
                    ));
                }
                Err(_) => return Err(region_error("The Room browser element reference is stale")),
            };
            if element.tab_id != target.tab_id
                || element.runtime_generation != environment.runtime_generation
                || element.document_revision != tab.document_revision
            {
                if let Some(previous) = previous {
                    let reason = if element.runtime_generation != environment.runtime_generation {
                        "Browser restarted"
                    } else {
                        "Browser document changed"
                    };
                    return Ok(popup_page_changed(previous, reason));
                }
                return Err(region_error(
                    "The popup element does not match the current Room browser document",
                ));
            }
            element.controller_node_ref
        };
        let result = self
            .room_browser_controller_command(
                room,
                RoomBrowserControllerCommand::PopupRegion {
                    target_id: tab.runtime_target_id.clone(),
                    document_id: tab.document_id.clone(),
                    request: RoomPopupRegionCommand {
                        card_id: card_id.into(),
                        tab_id: target.tab_id.clone(),
                        node_ref,
                        previous: previous.cloned(),
                        verification: target.verification.clone(),
                        done_text: target.done_text.clone(),
                        rebind,
                    },
                },
            )
            .await?;
        self.validate_room_popup_binding(room, authority)?;
        let current = match (
            self.room_environment_controller_tab_binding(room, &target.tab_id),
            previous,
        ) {
            (Ok(tab), _) => tab,
            (Err(crate::session::EnvironmentError::UnknownTab { .. }), Some(previous)) => {
                return Ok(popup_page_changed(previous, "Browser tab closed"));
            }
            (Err(_), _) => {
                return Err(region_error(
                    "The bound Room browser Tab ended during observation",
                ))
            }
        };
        let now = self
            .room_environment_snapshot(room)
            .map_err(|_| region_error("The bound Room browser ended during observation"))?;
        if now.runtime_generation != environment.runtime_generation
            || current.document_id != tab.document_id
            || current.document_revision != tab.document_revision
        {
            return Err(region_error(
                "The Room browser document changed during popup observation",
            ));
        }
        let RoomBrowserControllerResult::PopupRegion { observation } = result else {
            return Err(region_error(
                "The Room controller did not return a popup region",
            ));
        };
        let mut result: RegionObservation = serde_json::from_value(observation)
            .map_err(|_| region_error("The Room controller returned an invalid popup region"))?;
        if let RegionObservation::Present { region, .. } = &mut result {
            if region.tab_id != target.tab_id || region.document_id != tab.document_id {
                return Err(region_error(
                    "The observed popup region belongs to another browser document",
                ));
            }
            // Do not expose a raw controller reference as a Room action capability.
            let references = self
                .register_room_environment_element_references(
                    room,
                    &target.tab_id,
                    now.runtime_generation,
                    current.document_revision,
                    [region.reference.clone()],
                )
                .map_err(|_| {
                    region_error("The observed Room popup reference could not be bound")
                })?;
            region.reference = references.get(&region.reference).cloned().ok_or_else(|| {
                region_error("The observed Room popup reference was not registered")
            })?;
        }
        Ok(result)
    }

    // The watcher retains this immutable Room/card/Tab authority after the card has left the session.
    // Cleanup never needs a live document, element, or replacement Tab.
    pub(in crate::runtime) async fn release_bound_room_popup_region(
        &self,
        authority: &RuntimeInteractionRoomBrowser,
        card_id: &str,
        tab_id: &str,
    ) -> Result<(), DaemonError> {
        self.validate_room_popup_binding(&authority.session_id, authority)?;
        let command = RoomBrowserControllerCommand::ReleasePopupRegion {
            card_id: card_id.into(),
            tab_id: tab_id.into(),
        };
        let result = self
            .room_browser_controller_command(&authority.session_id, command.clone())
            .await;
        let result = match result {
            // The normal controller route has already reconciled this restart. This idempotent cleanup
            // may retry once on that exact recovery result, with the same immutable binding.
            Err(DaemonError::LocalTransport { message, .. }) if message == crate::runtime::browser_controller_process::CONTROLLER_RESTARTED_BEFORE_OPERATION => {
                self.validate_room_popup_binding(&authority.session_id, authority)?;
                self.room_browser_controller_command(&authority.session_id, command).await?
            }
            result => result?,
        };
        self.validate_room_popup_binding(&authority.session_id, authority)?;
        match result {
            RoomBrowserControllerResult::PopupRegion { observation }
                if observation
                    .get("released")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true) =>
            {
                Ok(())
            }
            _ => Err(region_error(
                "The Room controller did not release the retained popup region",
            )),
        }
    }

    pub(super) async fn recover_bound_room_popup_browser(
        &self,
        binding: &RuntimeInteractionRoomBrowser,
    ) -> Result<(), DaemonError> {
        self.validate_room_popup_binding(&binding.session_id, binding)?;
        let environment = self
            .room_environment_snapshot(&binding.session_id)
            .map_err(|_| region_error("The bound Room browser is unavailable"))?;
        if matches!(
            environment.lifecycle,
            crate::session::EnvironmentLifecycle::Stopped
                | crate::session::EnvironmentLifecycle::Stopping
                | crate::session::EnvironmentLifecycle::Failed
        ) {
            return Err(region_error(
                "The bound Room browser requires an explicit start",
            ));
        }
        self.reconcile_browser_controller_environment(&binding.session_id)
            .await?;
        Ok(())
    }

    pub(super) fn room_popup_authority(
        &self,
        room: &str,
        id: &str,
    ) -> Option<RuntimeInteractionRoomBrowser> {
        self.owned
            .session_store
            .get_session(room)
            .ok()?
            .active_interactions()
            .iter()
            .find(|card| card.id() == id)?
            .view()?
            .room_browser
            .clone()
    }
}
