// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::error::DaemonError;
use crate::local::RoomEnvironmentResourceInventory;
use crate::runtime::browser_controller_event::{RoomBrowserEvent, RoomBrowserEventBatch};
use crate::runtime::browser_controller_process::{
    BrowserControllerProcessSnapshot, BrowserControllerProcessState,
    BrowserControllerReconciliation,
};
use crate::session::{
    agent_environment_actor_id, EnvironmentActionRequest, EnvironmentComponent,
    EnvironmentComponentHealthState, EnvironmentError, EnvironmentLifecycle,
    RoomEnvironmentSnapshot,
};

use super::room_browser_controller::{controller_route_error, is_room_slice_unreachable};
use super::KernelRuntimeState;
use crate::transport::room_browser_controller::{
    RoomBrowserControllerCommand, RoomBrowserControllerResult,
};

// MP-08 / MP-10: Foreground observations supersede background health probes,
// even if they leave the controller and Room generations unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControllerGenerationObservation {
    pub generation: u64,
    pub recovery_pending: bool,
    pub revision: u64,
}

impl KernelRuntimeState {
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_browser_controller_process_store_for_test(
        &mut self,
        processes: crate::runtime::browser_controller_process::BrowserControllerProcessStore,
    ) {
        self.owned.browser_controller_processes = processes;
        self.owned
            .browser_controller_generations
            .lock()
            .expect("browser controller generation lock poisoned")
            .clear();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_forget_completed_browser_action_receipts(&self) {
        self.owned
            .browser_controller_processes
            .test_forget_completed_browser_actions();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_browser_action_cancellation_request_count(&self) -> usize {
        self.owned
            .browser_controller_processes
            .test_browser_action_cancellation_request_count()
    }

    pub fn browser_controller_process_enabled(&self) -> bool {
        self.owned.browser_controller_processes.is_enabled()
    }

    pub async fn ensure_browser_controller_process_started(
        &self,
        session_id: &str,
    ) -> Result<Option<BrowserControllerProcessSnapshot>, DaemonError> {
        if self
            .owned
            .durable_state_store
            .browser_import_pending_for_room(session_id)?
        {
            self.recover_pending_browser_import(session_id).await?;
        }
        let RoomBrowserControllerResult::Process { snapshot } = self
            .room_browser_controller_command(session_id, RoomBrowserControllerCommand::Acquire)
            .await?
        else {
            return Err(controller_route_error(
                "unexpected controller start response",
            ));
        };
        if let Some(snapshot) = snapshot.as_ref() {
            self.observe_browser_controller_generation(session_id, snapshot.runtime_generation)?;
        }
        Ok(snapshot)
    }

    pub async fn finish_room_environment_controller_start(
        &self,
        session_id: &str,
        operation: &'static str,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        let _start_guard = self
            .owned
            .room_environment_health_probes
            .begin_start(session_id);
        if !self.browser_controller_enabled_for_room(session_id) {
            let _ = self.update_room_environment_component_health(
                session_id,
                EnvironmentComponent::BrowserController,
                EnvironmentComponentHealthState::Unavailable,
                Some("controller_not_configured"),
            );
            let _ = self.update_room_environment_component_health(
                session_id,
                EnvironmentComponent::Browser,
                EnvironmentComponentHealthState::Unavailable,
                Some("controller_not_configured"),
            );
            let _ = self.transition_room_environment(session_id, EnvironmentLifecycle::Failed);
            return Err(DaemonError::LocalTransport {
                operation,
                message: "environment_controller_not_configured: Room Environment has no bound slice or browser controller configured; bind an Environment slice or configure CHARIOX_BROWSER_CONTROLLER_SCRIPT".into(),
            });
        }
        // Starting belongs to the actual runtime/generation transition. A delayed
        // completion or health refresh must not regress an already recovered Room.
        let snapshot = match self
            .ensure_browser_controller_process_started(session_id)
            .await
        {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::BrowserController,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("controller_start_failed"),
                );
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::Browser,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("controller_start_failed"),
                );
                let _ = self.transition_room_environment(
                    session_id,
                    self.owned
                        .room_environment_health_probes
                        .startup_recovery
                        .after_start_error(session_id, &error, std::time::Instant::now()),
                );
                return Err(error);
            }
        };
        // A missing native frame channel (slower video) or native codec (stills only, row 497) leaves the
        // component Ready (the Room's lifecycle is unchanged) and carries the reason as its diagnostic.
        let diagnostic = snapshot
            .and_then(|snapshot| snapshot.diagnostic_code)
            .filter(|code| {
                crate::runtime::browser_controller_process::is_native_display_diagnostic(code)
            });
        self.update_room_environment_component_health(
            session_id,
            EnvironmentComponent::BrowserController,
            EnvironmentComponentHealthState::Ready,
            diagnostic.as_deref(),
        )
        .map_err(|error| environment_runtime_error(operation, error))?;
        match self.reconcile_started_browser(session_id).await {
            Ok(_) => {
                let _ = self
                    .update_room_environment_component_health(
                        session_id,
                        EnvironmentComponent::Browser,
                        EnvironmentComponentHealthState::Ready,
                        None,
                    )
                    .map_err(|error| environment_runtime_error(operation, error))?;
                let result = self.complete_room_environment_start(session_id, operation);
                if result.is_ok() {
                    self.owned
                        .room_environment_health_probes
                        .startup_recovery
                        .reset(session_id);
                }
                result
            }
            Err(error) => {
                let (browser_diag, display_diag) = classify_start_reconcile_diagnostic(&error);
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::Browser,
                    EnvironmentComponentHealthState::Unavailable,
                    Some(browser_diag),
                );
                if let Some(display_diag) = display_diag {
                    let _ = self.update_room_environment_component_health(
                        session_id,
                        EnvironmentComponent::Desktop,
                        EnvironmentComponentHealthState::Unavailable,
                        Some(display_diag),
                    );
                }
                let _ = self.transition_room_environment(
                    session_id,
                    self.owned
                        .room_environment_health_probes
                        .startup_recovery
                        .after_start_error(session_id, &error, std::time::Instant::now()),
                );
                Err(error)
            }
        }
    }

    /// A browser that a slice (re)start just launched can still be settling:
    /// not listening yet, or slow while it restores the previous session's
    /// windows. The start's reconcile retries those transient controller
    /// failures with backoff before the Room fails: a retry starts only within
    /// the budget, and the last one still runs its own command timeout (5 s
    /// CDP locally, up to the 15 s relay timeout for a slice). Room commands on
    /// the session's lane, a Stop included, wait behind it meanwhile.
    async fn reconcile_started_browser(
        &self,
        session_id: &str,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        let deadline = tokio::time::Instant::now() + START_RECONCILE_BUDGET;
        let mut delay = START_RECONCILE_FIRST_DELAY;
        loop {
            match self
                .reconcile_browser_controller_environment(session_id)
                .await
            {
                Err(error)
                    if transient_started_browser_error(&error)
                        && tokio::time::Instant::now() + delay < deadline =>
                {
                    tracing::warn!(%error, ?delay, "Room browser not ready; retrying its reconcile");
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(START_RECONCILE_MAX_DELAY);
                }
                result => return result,
            }
        }
    }

    fn complete_room_environment_start(
        &self,
        session_id: &str,
        operation: &'static str,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        if let Some(slice) = self.owned.slice_store.environment_slice(session_id) {
            if slice.status != crate::slice::SliceStatus::Running {
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::Desktop,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("slice_not_running"),
                );
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::Streamer,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("slice_not_running"),
                );
                let _ = self.transition_room_environment(session_id, EnvironmentLifecycle::Failed);
                return Err(DaemonError::LocalTransport {
                    operation,
                    message: "browser_controller_unavailable: slice is not running".into(),
                });
            }
            if slice.display_mode == crate::slice::SliceDisplayMode::Headed {
                // A headed slice is not published as running until its provisioner has
                // started and health-checked both the desktop and selected streamer,
                // then discovered the worker kernel. Controller reconciliation above
                // proves that this is still the bound worker for the Room.
                self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::Desktop,
                    EnvironmentComponentHealthState::Ready,
                    None,
                )
                .map_err(|error| environment_runtime_error(operation, error))?;
                let environment = self
                    .update_room_environment_component_health(
                        session_id,
                        EnvironmentComponent::Streamer,
                        EnvironmentComponentHealthState::Ready,
                        None,
                    )
                    .map_err(|error| environment_runtime_error(operation, error))?;
                if environment.lifecycle == EnvironmentLifecycle::Ready {
                    return Ok(environment);
                }
                return self
                    .transition_room_environment(session_id, EnvironmentLifecycle::Ready)
                    .map_err(|error| environment_runtime_error(operation, error));
            }
        }
        // Without a bound headed slice, never advertise Desktop/Streamer as Ready,
        // and preserve Degraded readiness fences for computer input recovery.
        // Still complete Starting -> Ready once BrowserController and Browser are
        // verified so local or non-headed starts never remain stuck in Starting.
        let environment = self
            .room_environment_snapshot(session_id)
            .map_err(|error| environment_runtime_error(operation, error))?;
        if environment.lifecycle == EnvironmentLifecycle::Starting {
            return self
                .transition_room_environment(session_id, EnvironmentLifecycle::Ready)
                .map_err(|error| environment_runtime_error(operation, error));
        }
        Ok(environment)
    }

    pub async fn restore_browser_controller_viewport(
        &self,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        if let Err(error) = self
            .reconcile_browser_controller_environment(session_id)
            .await
        {
            let _ = self.update_room_environment_component_health(
                session_id,
                EnvironmentComponent::Browser,
                EnvironmentComponentHealthState::Degraded,
                Some("viewport_rollback_failed"),
            );
            if self
                .room_environment_snapshot(session_id)
                .is_ok_and(|environment| environment.lifecycle == EnvironmentLifecycle::Ready)
            {
                let _ =
                    self.transition_room_environment(session_id, EnvironmentLifecycle::Degraded);
            }
            return Err(error);
        }
        Ok(())
    }

    pub async fn apply_browser_controller_viewport(
        &self,
        session_id: &str,
        environment: &RoomEnvironmentSnapshot,
    ) -> Result<BrowserControllerReconciliation, DaemonError> {
        match self
            .room_browser_controller_command(
                session_id,
                RoomBrowserControllerCommand::Reconcile {
                    viewport: environment.viewport.clone(),
                    browser_bar_visible: environment.browser_bar_visible,
                },
            )
            .await?
        {
            RoomBrowserControllerResult::Reconciled {
                reconciliation: Some(reconciliation),
            } => Ok(reconciliation),
            _ => Err(controller_route_error(
                "controller did not verify canonical viewport",
            )),
        }
    }

    pub async fn reconcile_browser_controller_environment(
        &self,
        session_id: &str,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        let environment = self
            .room_environment_snapshot(session_id)
            .map_err(|error| environment_runtime_error("browser_controller.reconcile", error))?;
        let RoomBrowserControllerResult::Reconciled { reconciliation } = self
            .room_browser_controller_command(
                session_id,
                RoomBrowserControllerCommand::Reconcile {
                    viewport: environment.viewport,
                    browser_bar_visible: environment.browser_bar_visible,
                },
            )
            .await?
        else {
            return Err(controller_route_error(
                "unexpected controller reconcile response",
            ));
        };
        let Some(reconciliation) = reconciliation else {
            return self
                .room_environment_snapshot(session_id)
                .map_err(|error| environment_runtime_error("browser_controller.reconcile", error));
        };
        self.observe_browser_controller_reconciliation(session_id, reconciliation)
    }

    pub fn observe_browser_controller_reconciliation(
        &self,
        session_id: &str,
        reconciliation: BrowserControllerReconciliation,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        let controller_recovery_pending = self.observe_browser_controller_generation(
            session_id,
            reconciliation.process.runtime_generation,
        )?;
        let room_generation = self
            .room_environment_snapshot(session_id)
            .map_err(|error| environment_runtime_error("browser_controller.reconcile", error))?
            .runtime_generation;
        self.app_control().views().observe_browser_identity(
            session_id,
            room_generation,
            &reconciliation.browser.resource_inventory.browser_ids,
            &reconciliation
                .browser
                .tabs
                .iter()
                .map(|tab| tab.target_id.clone())
                .collect::<Vec<_>>(),
        );
        let focused_target_id = reconciliation.browser.focused_target_id.clone();
        let channel_diagnostic = reconciliation
            .process
            .diagnostic_code
            .clone()
            .filter(|code| {
                crate::runtime::browser_controller_process::is_native_display_diagnostic(code)
            });
        let tabs = reconciliation
            .browser
            .tabs
            .into_iter()
            .map(|tab| crate::session::EnvironmentTabObservation {
                runtime_target_id: tab.target_id,
                document_id: tab.document_id,
                url: tab.url,
                title: tab.title,
            })
            .collect();
        let mut environment = self
            .reconcile_room_environment_controller_tabs(
                session_id,
                tabs,
                focused_target_id.as_deref(),
            )
            .map_err(|error| environment_runtime_error("browser_controller.reconcile", error))?;
        if controller_recovery_pending {
            self.update_room_environment_component_health(
                session_id,
                EnvironmentComponent::BrowserController,
                EnvironmentComponentHealthState::Ready,
                Some(recovered_controller_diagnostic(
                    channel_diagnostic.as_deref(),
                )),
            )
            .map_err(|error| environment_runtime_error("browser_controller.recover", error))?;
            self.update_room_environment_component_health(
                session_id,
                EnvironmentComponent::Browser,
                EnvironmentComponentHealthState::Ready,
                None,
            )
            .map_err(|error| environment_runtime_error("browser_controller.recover", error))?;
            environment = self
                .complete_room_environment_browser_controller_recovery(session_id)
                .map_err(|error| environment_runtime_error("browser_controller.recover", error))?;
            self.complete_browser_controller_generation_recovery(session_id)?;
        } else {
            let current = environment
                .health
                .iter()
                .find(|health| health.component == EnvironmentComponent::BrowserController)
                .and_then(|health| health.diagnostic_code.as_deref());
            if let Some(diagnostic) =
                controller_display_diagnostic(current, channel_diagnostic.as_deref())
            {
                environment = self
                    .update_room_environment_component_health(
                        session_id,
                        EnvironmentComponent::BrowserController,
                        EnvironmentComponentHealthState::Ready,
                        diagnostic,
                    )
                    .map_err(|error| {
                        environment_runtime_error("browser_controller.observe", error)
                    })?;
            }
        }
        Ok(environment)
    }

    /// Return the home-authoritative identities for the physical resources
    /// observed by a Room-bound worker. This deliberately reuses the existing
    /// authenticated worker-controller reconciliation path; a SliceRecord
    /// alone is only a reservation and is not a browser/profile observation.
    pub async fn room_environment_resource_inventory(
        &self,
        session_id: &str,
        slice_id: &str,
    ) -> Result<RoomEnvironmentResourceInventory, DaemonError> {
        let binding = self
            .room_environment_slice(session_id)?
            .ok_or_else(|| controller_route_error("Room has no bound environment slice"))?;
        if binding.slice_id != slice_id {
            return Err(controller_route_error(
                "Room environment resource inventory slice identity mismatch",
            ));
        }
        let environment = self
            .room_environment_snapshot(session_id)
            .map_err(|error| {
                environment_runtime_error("environment.resource_inventory.get", error)
            })?;
        let RoomBrowserControllerResult::Reconciled {
            reconciliation: Some(reconciliation),
        } = self
            .room_browser_controller_health_probe(
                session_id,
                environment.viewport.clone(),
                environment.browser_bar_visible,
            )
            .await?
        else {
            return Err(controller_route_error(
                "bound worker did not return browser reconciliation",
            ));
        };
        let process = reconciliation.process;
        if process.state != BrowserControllerProcessState::Ready {
            return Err(controller_route_error(
                "bound worker browser controller is not ready",
            ));
        }
        if process.process_id.is_none() {
            return Err(controller_route_error(
                "bound worker browser controller has no process identity",
            ));
        }
        let browser_generation = reconciliation.browser.browser_generation;
        if browser_generation == 0 {
            return Err(controller_route_error(
                "bound worker browser reconciliation has no browser identity",
            ));
        }

        let resource_inventory = reconciliation.browser.resource_inventory;
        Ok(RoomEnvironmentResourceInventory {
            session_id: binding.session_id,
            environment_id: environment.environment_id,
            slice_id: binding.slice_id.clone(),
            // These are observed by the bound worker controller. They are not
            // derived from the controller generation or a Slice reservation.
            browser_ids: resource_inventory.browser_ids,
            profile_ids: resource_inventory.profile_ids,
        })
    }

    pub async fn manage_browser_environment_tab(
        &self,
        session_id: &str,
        execution_id: &str,
        tab_id: &str,
        action: crate::runtime::browser_controller_tab::BrowserTabAction,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        self.mutate_browser_environment_tab(session_id, execution_id, tab_id, action, true)
            .await
    }

    /// Recovery activation fulfills the retained intent; it is not a new
    /// user/agent Tab choice. Use the same binding, route and receipt checks.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn restore_browser_environment_tab_focus(
        &self,
        session_id: &str,
        tab_id: &str,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        let execution_id = format!("{:032x}", rand::random::<u128>());
        self.mutate_browser_environment_tab(
            session_id,
            &execution_id,
            tab_id,
            crate::runtime::browser_controller_tab::BrowserTabAction::Activate,
            false,
        )
        .await
    }

    async fn mutate_browser_environment_tab(
        &self,
        session_id: &str,
        execution_id: &str,
        tab_id: &str,
        action: crate::runtime::browser_controller_tab::BrowserTabAction,
        cancel_recovery_focus: bool,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        let binding = self
            .room_environment_controller_tab_binding(session_id, tab_id)
            .map_err(|error| environment_runtime_error("browser_controller.tab", error))?;
        // A new explicit Tab operation wins over pre-stop App focus intent.
        if cancel_recovery_focus {
            let _ = self.room_environment_cancel_app_recovery_focus(session_id);
        }
        let RoomBrowserControllerResult::Tab {
            result: Some(result),
        } = self
            .room_browser_controller_command(
                session_id,
                RoomBrowserControllerCommand::Tab {
                    execution_id: execution_id.to_string(),
                    target_id: binding.runtime_target_id.clone(),
                    document_id: binding.document_id.clone(),
                    action,
                },
            )
            .await?
        else {
            return Err(controller_route_error(
                "browser controller did not return a tab operation result",
            ));
        };
        result
            .validate(&binding.runtime_target_id, &binding.document_id, action)
            .map_err(|message| controller_route_error(&message))?;
        if action == crate::runtime::browser_controller_tab::BrowserTabAction::Close {
            // An acknowledged close is explicit user intent, even if Chromium
            // restarts before the App poll observes the missing target.
            self.app_control()
                .views()
                .unbind(session_id, &binding.runtime_target_id);
        }
        self.reconcile_browser_controller_environment(session_id)
            .await
    }

    pub async fn manage_browser_environment_tab_as_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        tab_id: &str,
        action: crate::runtime::browser_controller_tab::BrowserTabAction,
    ) -> Result<super::BrowserControllerActionExecution<RoomEnvironmentSnapshot>, DaemonError> {
        let execution_id = format!("{:032x}", rand::random::<u128>());
        self.reconcile_browser_controller_environment(session_id)
            .await?;
        let binding = self
            .room_environment_controller_tab_binding(session_id, tab_id)
            .map_err(|error| environment_runtime_error("browser_controller.tab", error))?;
        self.execute_browser_tab_mutation_as_agent(
            session_id,
            agent_id,
            tab_id,
            binding.document_revision,
            match action {
                crate::runtime::browser_controller_tab::BrowserTabAction::Activate => {
                    "browser_tab_activate"
                }
                crate::runtime::browser_controller_tab::BrowserTabAction::Close => {
                    "browser_tab_close"
                }
            },
            Some(&execution_id),
            async {
                use crate::runtime::browser_controller_tab::BrowserTabAction;
                match action {
                    // Only a person changes the tab Chrome shows: an agent selecting a tab
                    // keeps working in it from behind, and the view stays where it is.
                    BrowserTabAction::Activate => {
                        self.reconcile_browser_controller_environment(session_id)
                            .await
                    }
                    BrowserTabAction::Close => {
                        self.manage_browser_environment_tab(
                            session_id,
                            &execution_id,
                            tab_id,
                            action,
                        )
                        .await
                    }
                }
            },
        )
        .await
    }

    pub async fn navigate_browser_environment_history(
        &self,
        session_id: &str,
        execution_id: &str,
        tab_id: &str,
        action: crate::runtime::browser_controller_history::BrowserHistoryAction,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        let binding = self
            .room_environment_controller_tab_binding(session_id, tab_id)
            .map_err(|error| environment_runtime_error("browser_controller.history", error))?;
        let RoomBrowserControllerResult::History {
            result: Some(result),
        } = self
            .room_browser_controller_command(
                session_id,
                RoomBrowserControllerCommand::History {
                    execution_id: execution_id.to_string(),
                    target_id: binding.runtime_target_id.clone(),
                    document_id: binding.document_id,
                    action,
                },
            )
            .await?
        else {
            return Err(controller_route_error(
                "browser controller did not return a history operation result",
            ));
        };
        result
            .validate(&binding.runtime_target_id, action)
            .map_err(|message| controller_route_error(&message))?;
        self.reconcile_browser_controller_environment(session_id)
            .await
    }

    pub async fn navigate_browser_environment_history_as_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        tab_id: &str,
        action: crate::runtime::browser_controller_history::BrowserHistoryAction,
    ) -> Result<super::BrowserControllerActionExecution<RoomEnvironmentSnapshot>, DaemonError> {
        let execution_id = format!("{:032x}", rand::random::<u128>());
        self.reconcile_browser_controller_environment(session_id)
            .await?;
        let binding = self
            .room_environment_controller_tab_binding(session_id, tab_id)
            .map_err(|error| environment_runtime_error("browser_controller.history", error))?;
        let environment = self
            .reconcile_room_environment_actors(session_id, None)
            .map_err(|error| environment_runtime_error("browser_controller.history", error))?;
        let mut request = EnvironmentActionRequest::browser_mutation(
            agent_environment_actor_id(agent_id),
            environment.runtime_generation,
            match action {
                crate::runtime::browser_controller_history::BrowserHistoryAction::Back => {
                    "browser_history_back"
                }
                crate::runtime::browser_controller_history::BrowserHistoryAction::Forward => {
                    "browser_history_forward"
                }
                crate::runtime::browser_controller_history::BrowserHistoryAction::Reload => {
                    "browser_history_reload"
                }
            },
            tab_id,
            binding.document_revision,
        );
        // History addresses a tab, not an observed document. An earlier queued
        // navigation may replace that document before this action is admitted.
        // The runtime generation and tab reservation still fence execution.
        request.tab_preconditions.clear();
        self.execute_browser_mutation(
            session_id,
            request,
            Some(&execution_id),
            self.navigate_browser_environment_history(session_id, &execution_id, tab_id, action),
        )
        .await
    }

    pub async fn perform_browser_environment_locator_action(
        &self,
        session_id: &str,
        element_ref: &str,
        execution_id: &str,
        action: crate::runtime::browser_controller_action::BrowserLocatorAction,
        agent_id: Option<&str>,
        timeout_ms: u64,
    ) -> Result<crate::runtime::browser_controller_action::RoomBrowserActionResult, DaemonError>
    {
        action
            .validate()
            .and_then(|_| {
                crate::runtime::browser_controller_action::validate_browser_action_timeout(
                    timeout_ms,
                )
            })
            .map_err(|message| DaemonError::LocalTransport {
                operation: "browser_controller.action",
                message,
            })?;
        let environment = self
            .room_environment_snapshot(session_id)
            .map_err(|error| environment_runtime_error("browser_controller.action", error))?;
        let element = self
            .resolve_room_environment_element_reference(session_id, element_ref)
            .map_err(|error| environment_runtime_error("browser_controller.action", error))?;
        let binding = self
            .room_environment_controller_tab_binding(session_id, &element.tab_id)
            .map_err(|error| environment_runtime_error("browser_controller.action", error))?;
        if element.runtime_generation != environment.runtime_generation
            || element.document_revision != binding.document_revision
        {
            return Err(DaemonError::LocalTransport {
                operation: "browser_controller.action",
                message: "browser element reference became stale before dispatch".to_string(),
            });
        }

        let action_kind = action.kind();
        let response = self
            .room_browser_controller_command(
                session_id,
                RoomBrowserControllerCommand::Action {
                    agent_id: agent_id.map(str::to_owned),
                    execution_id: execution_id.to_string(),
                    target_id: binding.runtime_target_id.clone(),
                    document_id: binding.document_id.clone(),
                    node_ref: element.controller_node_ref.clone(),
                    action,
                    timeout_ms,
                },
            )
            .await?;
        let result = match response {
            RoomBrowserControllerResult::Action {
                result: Some(result),
            } => result,
            RoomBrowserControllerResult::ActionCancelled { controller_fenced } => {
                return Err(DaemonError::BrowserControllerActionCancelled { controller_fenced })
            }
            _ => {
                return Err(controller_route_error(
                    "browser controller did not return an action result",
                ))
            }
        };
        result
            .validate(
                &binding.runtime_target_id,
                &binding.document_id,
                action_kind,
            )
            .map_err(|message| controller_route_error(&message))?;

        Ok(result.into_room_result(
            session_id.to_string(),
            environment.environment_id,
            environment.runtime_generation,
            element.tab_id,
            element.document_revision,
            element_ref.to_string(),
        ))
    }

    pub async fn recover_browser_controller_after_fence(
        &self,
        session_id: &str,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        self.update_room_environment_component_health(
            session_id,
            EnvironmentComponent::BrowserController,
            EnvironmentComponentHealthState::Starting,
            Some("controller_fenced"),
        )
        .map_err(|error| environment_runtime_error("browser_controller.recover", error))?;
        self.update_room_environment_component_health(
            session_id,
            EnvironmentComponent::Browser,
            EnvironmentComponentHealthState::Starting,
            None,
        )
        .map_err(|error| environment_runtime_error("browser_controller.recover", error))?;
        let recovery = match self
            .ensure_browser_controller_process_started(session_id)
            .await
        {
            Ok(_) => {
                self.reconcile_browser_controller_environment(session_id)
                    .await
            }
            Err(error) => Err(error),
        };
        match recovery {
            Ok(environment) => Ok(environment),
            Err(error) => {
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::BrowserController,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("controller_recovery_failed"),
                );
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::Browser,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("controller_recovery_failed"),
                );
                let _ =
                    self.transition_room_environment(session_id, EnvironmentLifecycle::Degraded);
                Err(error)
            }
        }
    }

    pub async fn recover_browser_controller_after_restart(
        &self,
        session_id: &str,
        runtime_generation: u64,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        self.observe_browser_controller_generation(session_id, runtime_generation)?;
        match self
            .reconcile_browser_controller_environment(session_id)
            .await
        {
            Ok(environment) => Ok(environment),
            Err(error) => {
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::BrowserController,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("controller_recovery_failed"),
                );
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::Browser,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("controller_recovery_failed"),
                );
                let _ =
                    self.transition_room_environment(session_id, EnvironmentLifecycle::Degraded);
                Err(error)
            }
        }
    }

    pub async fn perform_browser_environment_locator_action_as_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        element_ref: &str,
        action: crate::runtime::browser_controller_action::BrowserLocatorAction,
        timeout_ms: u64,
    ) -> Result<
        super::BrowserControllerActionExecution<
            crate::runtime::browser_controller_action::RoomBrowserActionResult,
        >,
        DaemonError,
    > {
        let element = self
            .resolve_room_environment_element_reference(session_id, element_ref)
            .map_err(|error| environment_runtime_error("browser_controller.action", error))?;
        let action_kind = action.kind();
        let execution_id = format!("{:032x}", rand::random::<u128>());
        self.execute_browser_mutation_as_agent(
            session_id,
            agent_id,
            &element.tab_id,
            element.document_revision,
            action_kind,
            Some(&execution_id),
            self.perform_browser_environment_locator_action(
                session_id,
                element_ref,
                &execution_id,
                action,
                Some(agent_id),
                timeout_ms,
            ),
        )
        .await
    }

    pub async fn handle_browser_environment_dialog(
        &self,
        session_id: &str,
        execution_id: &str,
        tab_id: &str,
        action: crate::runtime::browser_controller_action::BrowserDialogAction,
    ) -> Result<crate::runtime::browser_controller_action::RoomBrowserDialogResult, DaemonError>
    {
        action
            .validate()
            .map_err(|message| DaemonError::LocalTransport {
                operation: "browser_controller.dialog",
                message,
            })?;
        let environment = self
            .room_environment_snapshot(session_id)
            .map_err(|error| environment_runtime_error("browser_controller.dialog", error))?;
        let binding = self
            .room_environment_controller_tab_binding(session_id, tab_id)
            .map_err(|error| environment_runtime_error("browser_controller.dialog", error))?;
        let target_id = binding.runtime_target_id.clone();
        let document_id = binding.document_id.clone();
        let RoomBrowserControllerResult::Dialog { result } = self
            .room_browser_controller_command(
                session_id,
                RoomBrowserControllerCommand::Dialog {
                    execution_id: execution_id.to_string(),
                    target_id,
                    document_id,
                    action,
                },
            )
            .await?
        else {
            return Err(controller_route_error(
                "unexpected controller dialog response",
            ));
        };
        let result = result.ok_or_else(|| DaemonError::LocalTransport {
            operation: "browser_controller.dialog",
            message: "browser controller is not enabled".to_string(),
        })?;
        Ok(result.into_room_result(
            session_id.to_string(),
            environment.environment_id,
            environment.runtime_generation,
            tab_id.to_string(),
            binding.document_revision,
        ))
    }

    pub async fn handle_browser_environment_dialog_as_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        tab_id: &str,
        action: crate::runtime::browser_controller_action::BrowserDialogAction,
    ) -> Result<
        super::BrowserControllerActionExecution<
            crate::runtime::browser_controller_action::RoomBrowserDialogResult,
        >,
        DaemonError,
    > {
        let environment = self
            .room_environment_snapshot(session_id)
            .map_err(|error| environment_runtime_error("browser_controller.dialog", error))?;
        let tab = environment
            .tabs
            .iter()
            .find(|candidate| candidate.tab_id == tab_id)
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "browser_controller.dialog",
                message: format!("Room browser tab `{tab_id}` is not available"),
            })?;
        let execution_id = format!("{:032x}", rand::random::<u128>());
        self.execute_browser_mutation_as_agent(
            session_id,
            agent_id,
            tab_id,
            tab.document_revision,
            "dialog",
            Some(&execution_id),
            self.handle_browser_environment_dialog(session_id, &execution_id, tab_id, action),
        )
        .await
    }

    pub async fn configure_browser_environment_downloads(
        &self,
        session_id: &str,
        execution_id: &str,
        tab_id: &str,
    ) -> Result<
        crate::runtime::browser_controller_file_transfer::RoomBrowserDownloadsResult,
        DaemonError,
    > {
        let environment = self
            .room_environment_snapshot(session_id)
            .map_err(|error| environment_runtime_error("browser_controller.downloads", error))?;
        let binding = self
            .room_environment_controller_tab_binding(session_id, tab_id)
            .map_err(|error| environment_runtime_error("browser_controller.downloads", error))?;
        let target_id = binding.runtime_target_id.clone();
        let document_id = binding.document_id.clone();
        let response = self
            .room_browser_controller_command(
                session_id,
                RoomBrowserControllerCommand::ConfigureDownloads {
                    execution_id: execution_id.to_string(),
                    target_id,
                    document_id,
                },
            )
            .await?;
        let result = match response {
            RoomBrowserControllerResult::Downloads { result } => result,
            RoomBrowserControllerResult::ActionCancelled { controller_fenced } => {
                return Err(DaemonError::BrowserControllerActionCancelled { controller_fenced });
            }
            _ => {
                return Err(controller_route_error(
                    "unexpected controller downloads response",
                ))
            }
        };
        let result = result.ok_or_else(|| DaemonError::LocalTransport {
            operation: "browser_controller.downloads",
            message: "browser controller is not enabled".to_string(),
        })?;
        Ok(result.into_room_result(
            session_id.to_string(),
            environment.environment_id,
            environment.runtime_generation,
            tab_id.to_string(),
            binding.document_revision,
        ))
    }

    pub async fn upload_browser_environment_files(
        &self,
        session_id: &str,
        execution_id: &str,
        element_ref: &str,
        files: crate::runtime::browser_controller_file_transfer::BrowserUploadFiles,
    ) -> Result<
        crate::runtime::browser_controller_file_transfer::RoomBrowserUploadResult,
        DaemonError,
    > {
        let environment = self
            .room_environment_snapshot(session_id)
            .map_err(|error| environment_runtime_error("browser_controller.upload", error))?;
        let element = self
            .resolve_room_environment_element_reference(session_id, element_ref)
            .map_err(|error| environment_runtime_error("browser_controller.upload", error))?;
        let binding = self
            .room_environment_controller_tab_binding(session_id, &element.tab_id)
            .map_err(|error| environment_runtime_error("browser_controller.upload", error))?;
        if element.runtime_generation != environment.runtime_generation
            || element.document_revision != binding.document_revision
        {
            return Err(DaemonError::LocalTransport {
                operation: "browser_controller.upload",
                message: "browser element reference became stale before upload".to_string(),
            });
        }
        let target_id = binding.runtime_target_id.clone();
        let document_id = binding.document_id.clone();
        let controller_node_ref = element.controller_node_ref.clone();
        let response = self
            .room_browser_controller_command(
                session_id,
                RoomBrowserControllerCommand::Upload {
                    execution_id: execution_id.to_string(),
                    target_id,
                    document_id,
                    node_ref: controller_node_ref,
                    files,
                },
            )
            .await?;
        let result = match response {
            RoomBrowserControllerResult::Upload { result } => result,
            RoomBrowserControllerResult::ActionCancelled { controller_fenced } => {
                return Err(DaemonError::BrowserControllerActionCancelled { controller_fenced });
            }
            _ => {
                return Err(controller_route_error(
                    "unexpected controller upload response",
                ))
            }
        };
        let result = result.ok_or_else(|| DaemonError::LocalTransport {
            operation: "browser_controller.upload",
            message: "browser controller is not enabled".to_string(),
        })?;
        Ok(result.into_room_result(
            session_id.to_string(),
            environment.environment_id,
            environment.runtime_generation,
            element.tab_id,
            element.document_revision,
            element_ref.to_string(),
        ))
    }

    pub async fn set_browser_environment_permission(
        &self,
        session_id: &str,
        execution_id: &str,
        tab_id: &str,
        permission: crate::runtime::browser_controller_permission::BrowserPermissionName,
        setting: crate::runtime::browser_controller_permission::BrowserPermissionSetting,
    ) -> Result<
        crate::runtime::browser_controller_permission::RoomBrowserPermissionResult,
        DaemonError,
    > {
        let environment = self
            .room_environment_snapshot(session_id)
            .map_err(|error| environment_runtime_error("browser_controller.permission", error))?;
        let binding = self
            .room_environment_controller_tab_binding(session_id, tab_id)
            .map_err(|error| environment_runtime_error("browser_controller.permission", error))?;
        let target_id = binding.runtime_target_id.clone();
        let document_id = binding.document_id.clone();
        let response = self
            .room_browser_controller_command(
                session_id,
                RoomBrowserControllerCommand::Permission {
                    execution_id: execution_id.to_string(),
                    target_id,
                    document_id,
                    permission,
                    setting,
                },
            )
            .await?;
        let result = match response {
            RoomBrowserControllerResult::Permission { result } => result,
            RoomBrowserControllerResult::ActionCancelled { controller_fenced } => {
                return Err(DaemonError::BrowserControllerActionCancelled { controller_fenced });
            }
            _ => {
                return Err(controller_route_error(
                    "unexpected controller permission response",
                ))
            }
        };
        let result = result.ok_or_else(|| DaemonError::LocalTransport {
            operation: "browser_controller.permission",
            message: "browser controller is not enabled".to_string(),
        })?;
        Ok(result.into_room_result(
            session_id.to_string(),
            environment.environment_id,
            environment.runtime_generation,
            tab_id.to_string(),
            binding.document_revision,
        ))
    }

    pub async fn poll_browser_environment_events(
        &self,
        session_id: &str,
        browser_generation: u64,
        cursor: u64,
        limit: u16,
    ) -> Result<RoomBrowserEventBatch, DaemonError> {
        let RoomBrowserControllerResult::Events { batch } = self
            .room_browser_controller_command(
                session_id,
                RoomBrowserControllerCommand::PollEvents {
                    browser_generation,
                    cursor,
                    limit,
                },
            )
            .await?
        else {
            return Err(controller_route_error(
                "unexpected controller events response",
            ));
        };
        let batch = batch.ok_or_else(|| DaemonError::LocalTransport {
            operation: "browser_controller.events",
            message: "browser controller is not enabled".to_string(),
        })?;
        let browser_disconnected = batch
            .events
            .iter()
            .any(|event| event.kind == "browser_disconnected");
        let unknown_live_target = batch.events.iter().any(|event| {
            matches!(event.kind.as_str(), "target_created" | "target_changed")
                && event.target_id.as_deref().is_some_and(|target_id| {
                    self.room_environment_tab_id_for_controller_target(session_id, target_id)
                        .ok()
                        .flatten()
                        .is_none()
                })
        });
        if unknown_live_target && !browser_disconnected {
            self.reconcile_browser_controller_environment(session_id)
                .await?;
        }
        let events = batch
            .events
            .into_iter()
            .filter_map(|event| {
                let tab_id = match event.target_id.as_deref() {
                    Some(target_id) => Some(
                        self.room_environment_tab_id_for_controller_target(session_id, target_id)
                            .ok()??,
                    ),
                    None if matches!(
                        event.kind.as_str(),
                        "browser_connected" | "browser_disconnected"
                    ) =>
                    {
                        None
                    }
                    None => return None,
                };
                Some(RoomBrowserEvent {
                    event_id: event.event_id,
                    kind: event.kind,
                    tab_id,
                    document_id: event.document_id,
                    data: event.data,
                })
            })
            .collect();
        Ok(RoomBrowserEventBatch {
            browser_generation: batch.browser_generation,
            events,
            next_cursor: batch.next_cursor,
            replay_gap: batch.replay_gap,
        })
    }

    pub async fn stop_browser_controller_process(
        &self,
        session_id: &str,
    ) -> Result<Option<BrowserControllerProcessSnapshot>, DaemonError> {
        let RoomBrowserControllerResult::Process { snapshot } = self
            .room_browser_controller_command(session_id, RoomBrowserControllerCommand::Release)
            .await?
        else {
            return Err(controller_route_error(
                "unexpected controller stop response",
            ));
        };
        let mut generations = self
            .owned
            .browser_controller_generations
            .lock()
            .map_err(|_| controller_generation_error("generation lock poisoned"))?;
        // Release already completed; retiring its generation is kernel cleanup.
        generations.remove(session_id);
        Ok(snapshot)
    }

    pub async fn stop_managed_room_environment_runtime(
        &self,
        session_id: &str,
    ) -> Result<RoomEnvironmentSnapshot, DaemonError> {
        self.authorize_current_external_command()?;
        self.begin_stop_room_environment(session_id)
            .map_err(|error| environment_runtime_error("environment.stop", error))?;
        match self.stop_browser_controller_process(session_id).await {
            Ok(_) => {}
            // The controller lived in the slice, which is gone: nothing to release.
            Err(error) if is_room_slice_unreachable(&error) => {
                self.owned
                    .browser_controller_generations
                    .lock()
                    .map_err(|_| controller_generation_error("generation lock poisoned"))?
                    .remove(session_id);
            }
            Err(error) => {
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::BrowserController,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("controller_stop_failed"),
                );
                let _ = self.transition_room_environment(session_id, EnvironmentLifecycle::Failed);
                return Err(error);
            }
        }
        // Stop was admitted before release. Always settle its terminal state,
        // including release failure, after in-flight grant revocation.
        self.update_room_environment_component_health(
            session_id,
            EnvironmentComponent::BrowserController,
            EnvironmentComponentHealthState::Unavailable,
            None,
        )
        .map_err(|error| environment_runtime_error("environment.stop", error))?;
        self.complete_stop_room_environment(session_id)
            .map_err(|error| environment_runtime_error("environment.stop", error))
    }

    pub async fn shutdown_browser_controller_process(
        &self,
    ) -> Result<Option<BrowserControllerProcessSnapshot>, DaemonError> {
        let processes = self.owned.browser_controller_processes.clone();
        let snapshot = tokio::task::spawn_blocking(move || processes.shutdown())
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "browser_controller_process.shutdown",
                message: error.to_string(),
            })?
            .map_err(|message| DaemonError::LocalTransport {
                operation: "browser_controller_process.shutdown",
                message,
            })?;
        self.owned
            .browser_controller_generations
            .lock()
            .map_err(|_| controller_generation_error("generation lock poisoned"))?
            .clear();
        Ok(snapshot)
    }

    pub fn observe_browser_controller_generation(
        &self,
        session_id: &str,
        generation: u64,
    ) -> Result<bool, DaemonError> {
        let mut generations = self
            .owned
            .browser_controller_generations
            .lock()
            .map_err(|_| controller_generation_error("generation lock poisoned"))?;
        let mut began_recovery = false;
        let recovery_pending = match generations.get_mut(session_id) {
            Some(observation) => {
                observation.revision += 1;
                if observation.generation != generation {
                    observation.generation = generation;
                    observation.recovery_pending = true;
                    began_recovery = true;
                }
                observation.recovery_pending
            }
            None => {
                generations.insert(
                    session_id.to_string(),
                    ControllerGenerationObservation {
                        generation,
                        recovery_pending: false,
                        revision: 1,
                    },
                );
                false
            }
        };
        if began_recovery {
            self.app_control()
                .views()
                .suspend_for_cold_start(session_id);
            self.begin_room_environment_browser_controller_recovery(session_id)
                .map_err(|error| environment_runtime_error("browser_controller.recover", error))?;
            self.update_room_environment_component_health(
                session_id,
                EnvironmentComponent::BrowserController,
                EnvironmentComponentHealthState::Starting,
                Some("controller_restarted"),
            )
            .map_err(|error| environment_runtime_error("browser_controller.recover", error))?;
            self.update_room_environment_component_health(
                session_id,
                EnvironmentComponent::Browser,
                EnvironmentComponentHealthState::Starting,
                None,
            )
            .map_err(|error| environment_runtime_error("browser_controller.recover", error))?;
        }
        // Publish both Starting components before another observer can see the
        // pending generation and complete its recovery. These mutations do not await.
        drop(generations);
        Ok(recovery_pending)
    }

    fn complete_browser_controller_generation_recovery(
        &self,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        let mut generations = self
            .owned
            .browser_controller_generations
            .lock()
            .map_err(|_| controller_generation_error("generation lock poisoned"))?;
        if let Some(observation) = generations.get_mut(session_id) {
            observation.recovery_pending = false;
            observation.revision += 1;
        }
        Ok(())
    }
}

const START_RECONCILE_BUDGET: std::time::Duration = std::time::Duration::from_secs(20);
const START_RECONCILE_FIRST_DELAY: std::time::Duration = std::time::Duration::from_millis(500);
const START_RECONCILE_MAX_DELAY: std::time::Duration = std::time::Duration::from_secs(4);

/// Controller failures of a browser that is still starting, as the controller
/// reports them, locally or through the relay.
fn transient_started_browser_error(error: &DaemonError) -> bool {
    let message = error.to_string();
    crate::runtime::browser_controller_process::TRANSIENT_CONTROLLER_CODES
        .iter()
        .any(|code| {
            message.contains(
                &crate::runtime::browser_controller_process::controller_error_marker(code),
            )
        })
}

/// Specific health diagnostics for Room start reconciliation failures so the
/// Room snapshot never obscures why a start failed (missing/slow display,
/// controller timeout, or browser reconcile error).
fn classify_start_reconcile_diagnostic(
    error: &DaemonError,
) -> (&'static str, Option<&'static str>) {
    let message = error.to_string();
    if message.contains(
        &crate::runtime::browser_controller_process::controller_error_marker(
            "display_program_missing",
        ),
    ) {
        return ("display_program_missing", Some("display_program_missing"));
    }
    if message.contains(
        &crate::runtime::browser_controller_process::controller_error_marker(
            "display_program_timeout",
        ),
    ) {
        return ("display_program_timeout", Some("display_program_timeout"));
    }
    if message.contains(
        &crate::runtime::browser_controller_process::controller_error_marker(
            "viewport_apply_failed",
        ),
    ) {
        return ("viewport_apply_failed", Some("viewport_apply_failed"));
    }
    if message.contains("timed out after") {
        return ("controller_reconcile_timeout", None);
    }
    ("browser_reconcile_failed", None)
}

fn controller_generation_error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "browser_controller.recover",
        message: message.to_string(),
    }
}

pub fn environment_runtime_error(operation: &'static str, error: EnvironmentError) -> DaemonError {
    match error {
        EnvironmentError::RoomNotFound { session_id } => {
            DaemonError::SessionNotFound { session_id }
        }
        other => DaemonError::LocalTransport {
            operation,
            message: format!("{}: {other:?}", other.code()),
        },
    }
}

#[cfg(test)]
mod stop_revocation_tests;

/// The BrowserController note after an observation of the same controller whose native display diagnostic is
/// `channel`, or None when the note stays. A recovery marker keeps its retry hint and gains a newly found reason
/// (the codec probe can answer after the Room is Ready); otherwise the observation restores or clears the diagnostic.
pub fn controller_display_diagnostic<'a>(
    current: Option<&str>,
    channel: Option<&'a str>,
) -> Option<Option<&'a str>> {
    if current.is_some_and(|code| code.starts_with("controller_recovered")) {
        let recovered = recovered_controller_diagnostic(Some(channel?));
        return (current != Some(recovered)).then_some(Some(recovered));
    }
    let marked = current.filter(|code| {
        crate::runtime::browser_controller_process::is_native_display_diagnostic(code)
    });
    (channel != marked).then_some(channel)
}

/// Both facts in one code: the retry hint and the slower video (or the stills-only codec).
fn recovered_controller_diagnostic(channel: Option<&str>) -> &'static str {
    match channel {
        Some(crate::runtime::browser_controller_process::NATIVE_CODEC_UNAVAILABLE) => {
            "controller_recovered_native_codec_unavailable"
        }
        Some(_) => "controller_recovered_native_frame_channel_unavailable",
        None => "controller_recovered",
    }
}
