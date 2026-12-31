// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! App view invocation and error helpers.
//! Kernel-Chromium Room App Tabs have been removed; views run natively via
//! `UserAppView` / `ClientAppView` and backend-served view actions.
use super::KernelRuntimeState;
use crate::{
    error::DaemonError,
    local::{
        AppFrontendAsset, AppRequestErrorCode, AppViewChannelError, LocalDaemonRequest,
        LocalDaemonResponse,
    },
    runtime::{
        app_call_errors, app_host_broker,
        app_views::{AppViewBinding, ViewCall},
        app_worker::AppWorkerError,
        command::KernelCommand,
    },
};
use base64::Engine;
use chariox_app_runtime::app_catalog::{Actor, CallerContext};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::Duration;

impl KernelRuntimeState {
    /// Determine the owner scope at dispatch, independently of any approval for a particular action.
    pub(crate) fn app_agent_actor(&self, id: &str) -> Actor {
        let for_owner = if let Some(kernel) = id.strip_prefix("assistant@") {
            self.kernel_checks_for_guests(kernel)
        } else {
            self.owned.agent_store.get_agent(id).is_ok_and(|agent| {
                !agent.archived()
                    && !agent.works_for_a_guest()
                    && self
                        .owned
                        .session_store
                        .get_session(agent.session_id())
                        .is_ok_and(|session| !self.sends_for_a_guest(&session, &agent))
            })
        };
        if for_owner {
            Actor::AgentForOwner(id.into())
        } else {
            Actor::Agent(id.into())
        }
    }

    pub async fn execute_app_view_request(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Option<Result<LocalDaemonResponse, DaemonError>> {
        let owner = match request {
            LocalDaemonRequest::SetAppViewPanel(_) | LocalDaemonRequest::InspectAppView(_) => {
                match crate::runtime::app_control::owner(command) {
                    Ok(owner) => owner,
                    Err(code) => return Some(Ok(crate::runtime::app_control::failed(code))),
                }
            }
            _ => return None,
        };
        Some(match request {
            LocalDaemonRequest::InspectAppView(request) => {
                if request.session_id.is_empty()
                    && !command.is_terminal_caller()
                    && self.assistant_caller(command).is_none()
                {
                    return Some(Err(DaemonError::UserDomainRefused {
                        reason: crate::error::UserDomainRefusalReason::NotGranted,
                    }));
                }
                self.inspect_app_view(owner, request).await
            }
            LocalDaemonRequest::SetAppViewPanel(_) => Ok(crate::runtime::app_control::failed(
                AppRequestErrorCode::NotFound,
            )),
            _ => return None,
        })
    }

    pub async fn invoke_app_view_tool(
        &self,
        caller: ViewCaller<'_>,
        binding: &AppViewBinding,
        tool: &str,
        input: Value,
        tracked: &mut ViewCall,
    ) -> Result<Value, AppViewChannelError> {
        self.invoke_app_view_tool_classified(caller, binding, tool, input, tracked)
            .await
            .map_err(|classified| classified.error)
    }

    pub async fn invoke_app_view_tool_classified(
        &self,
        caller: ViewCaller<'_>,
        binding: &AppViewBinding,
        tool: &str,
        input: Value,
        tracked: &mut ViewCall,
    ) -> Result<Value, ClassifiedViewCallError> {
        let unavailable = |disposition| ClassifiedViewCallError {
            error: view_error("APP_UNAVAILABLE", "The App is not running"),
            disposition,
        };
        let not_admitted = |error| ClassifiedViewCallError {
            error,
            disposition: ViewCallErrorDisposition::NotAdmitted,
        };
        let domain_refusal = |error| ClassifiedViewCallError {
            error,
            disposition: ViewCallErrorDisposition::DomainRefusal,
        };
        let ambiguous = |error| ClassifiedViewCallError {
            error,
            disposition: ViewCallErrorDisposition::AmbiguousExecution,
        };
        // MP-08/MP-11: an agent's call needs its own App grant before any lease,
        // tool or host action (clipboard, links) runs. An assistant holds none: it acts in the
        // person's view with the person's App permissions, past the agent gates (row 1176).
        let granted_agent = caller
            .agent()
            .filter(|agent| !self.owned.is_assistant_agent(agent));
        let authority = crate::runtime::app_view_authority::AppViewAuthority::new(
            self.owned.agent_store.clone(),
            granted_agent,
            &binding.installation,
            tracked.run_fence(),
            granted_agent.map(|agent| self.app_binding_epoch(agent.id(), &binding.installation)),
        );
        authority.check().map_err(domain_refusal)?;
        let cancelled = authority.clone();
        let operation_budget = tracked
            .operation_budget()
            .fork(move || cancelled.is_cancelled());
        // An open App page polls continuously on its own (`view_changes`, `view_state`,
        // Camera's `camera_preview_frame`/`camera_status`, hide/close `camera_viewfinder_stop`);
        // only an explicit person press or open may take foreground under memory pressure
        // or clear a failed worker's restart backoff/quarantine.
        let is_background_poll = is_background_poll_view_method(tool);
        let explicit_person = is_explicit_person_view_call(&caller, tool);
        let leased = tokio::select! {
            result = async {
                if explicit_person {
                    self.app_lease_on_demand_for_person(&binding.owner, &binding.installation)
                        .await
                } else {
                    self.app_lease_on_demand(&binding.owner, &binding.installation)
                        .await
                }
            } => result,
            () = authority.cancelled() => return Err(domain_refusal(agent_not_granted())),
            () = tracked.cancelled() => return Err(not_admitted(view_error("CANCELLED", "The calling view went away"))),
        };
        let lease = match leased {
            Ok(lease) => lease,
            Err(_)
                if self
                    .app_updating(&binding.owner, &binding.installation)
                    .await =>
            {
                return Err(not_admitted(coded(app_call_errors::updating())));
            }
            Err(DaemonError::RelayTransport {
                operation: "app.tools",
                code,
                message,
                ..
            }) if matches!(caller, ViewCaller::Owner(_)) => {
                if explicit_person && crate::runtime::app_on_demand::is_view_start_error_code(&code)
                {
                    return Err(not_admitted(view_error(&code, &message)));
                }
                let (view_code, page_sentence) =
                    crate::runtime::app_on_demand::view_start_error(&code);
                return Err(not_admitted(view_error(view_code, page_sentence)));
            }
            Err(DaemonError::RelayTransport { code, message, .. })
                if code == "app_update_required" =>
            {
                return Err(not_admitted(view_error("APP_UPDATE_REQUIRED", &message)));
            }
            Err(DaemonError::RelayTransport {
                operation: "app.tools",
                code,
                message,
                ..
            }) => {
                tracing::warn!(
                    owner = %binding.owner,
                    installation = %binding.installation,
                    tool,
                    failure_code = %code,
                    reason = %message,
                    "agent app view call unavailable after start failure"
                );
                return Err(unavailable(ViewCallErrorDisposition::NotAdmitted));
            }
            Err(DaemonError::LocalTransport {
                operation: "app.tools",
                message,
            })
            | Err(DaemonError::AppViewUnavailable { message }) => {
                return Err(not_admitted(view_error("APP_UNAVAILABLE", &message)));
            }
            Err(_) => return Err(unavailable(ViewCallErrorDisposition::NotAdmitted)),
        };
        if tracked.is_cancelled() {
            return Err(not_admitted(view_error(
                "CANCELLED",
                "The calling view went away",
            )));
        }
        authority.check().map_err(domain_refusal)?;
        if lease.catalog().generation() != binding.generation {
            return Err(not_admitted(view_error(
                "APP_VIEW_STALE",
                "The App was updated; reopen its view",
            )));
        }
        if matches!(tool, "host.clipboard_write" | "host.open_link") {
            let turn = caller.agent().and_then(|agent| self.view_agent_turn(agent));
            let caller_context = view_caller(binding, caller, turn);
            app_host_broker::refuse_for_a_guest(
                self,
                &[app_host_broker::caller_context_value(&caller_context)],
            )
            .await
            .map_err(|error| domain_refusal(view_error(&error.code, &error.message)))?;
            let result = app_host_broker::AppHostBroker::new(
                self.owned.durable_state_store.clone(),
                binding.owner.clone(),
                lease.catalog().clone(),
                self.app_control().admission(),
            )
            .request_view(
                tool,
                input,
                &caller_context,
                authority.clone(),
                operation_budget,
            )
            .await
            .map_err(|error| {
                let err = view_error(&error.code, &error.message);
                if error.code == "APP_BUSY" {
                    not_admitted(err)
                } else {
                    domain_refusal(err)
                }
            });
            authority.check().map_err(domain_refusal)?;
            return result;
        }
        let action = tool;
        let tool = view_call_tool(lease.catalog(), binding.generation, tool).map_err(|err| {
            if err.code == "APP_VIEW_STALE" {
                not_admitted(err)
            } else {
                domain_refusal(err)
            }
        })?;
        let slot = if is_background_poll {
            lease.reserve_call_quiet(Duration::from_secs(30))
        } else {
            lease.reserve_call(Duration::from_secs(30))
        }
        .map_err(|err| not_admitted(view_call_error(err)))?;
        slot.validate_input(&tool, &input)
            .map_err(|error| domain_refusal(coded(app_call_errors::input_error(&error))))?;
        let permit = self
            .app_control()
            .try_admit()
            .map_err(|_| not_admitted(coded(app_call_errors::admission_busy())))?;
        let store = self.owned.durable_state_store.clone();
        let turn = caller.agent().and_then(|agent| self.view_agent_turn(agent));
        let approved = matches!(
            caller,
            ViewCaller::ApprovedAgent(_) | ViewCaller::RemoteAssistant { approved: true, .. }
        );
        let mut caller = view_caller(binding, caller, turn);
        if let Actor::Agent(id) = &caller.actor {
            caller.actor = self.app_agent_actor(id);
        }
        // Held until the call is answered or dropped: the approval is for this call alone.
        let _approval = approved.then(|| {
            self.app_control()
                .approved_operations()
                .approve(&caller.operation_id)
        });
        // Until it is answered, too: a sound that the App starts for this press is heard where it was pressed.
        let _press = tracked
            .screen()
            .map(|screen| self.app_sounds().pressed(&caller.operation_id, screen));
        let _recipient = self.app_control().approved_operations().recipient(
            &caller.operation_id,
            action,
            &input,
        );
        let tool_name = tool;
        let still_granted = authority.clone();
        let response = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            still_granted
                .enqueue(|| {
                    store
                        .enqueue_app_tool(slot, &tool_name, input, caller, operation_budget)
                        .map_err(|error| coded(app_call_errors::enqueue_error(&error)))
                })
                .map_err(|err| {
                    if err.code == "NOT_GRANTED" {
                        domain_refusal(err)
                    } else {
                        not_admitted(err)
                    }
                })
        })
        .await
        .map_err(|_| unavailable(ViewCallErrorDisposition::AmbiguousExecution))??;
        // Dropping the pending reply makes the worker peer send `cancel`.
        // From this point on, the worker received the call and may have acted.
        let reply = tokio::select! {
            () = authority.cancelled() => return Err(ambiguous(agent_not_granted())),
            reply = response.receive() => reply
                .map_err(|error| ambiguous(coded(app_call_errors::worker_call_error(&error))))?,
            () = tracked.cancelled() => {
                return Err(ambiguous(view_error("CANCELLED", "The calling view went away")));
            }
        };
        let permit = self
            .app_control()
            .admit_reply(reply.remaining(crate::session::unix_epoch_ms()))
            .await
            .map_err(|_| ambiguous(coded(app_call_errors::reply_unrecorded())))?;
        let store = self.owned.durable_state_store.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            authority
                .commit(|| {
                    Ok(store
                        .accept_app_tool_reply(reply)
                        .map_err(app_error_classified))
                })
                .unwrap_or_else(|err| Err(ambiguous(err)))
        })
        .await
        .map_err(|_| unavailable(ViewCallErrorDisposition::AmbiguousExecution))?
    }

    /// The agent's running turn, when it has one the App context can carry.
    pub fn view_agent_turn(&self, agent: &crate::agent::AgentInstance) -> Option<String> {
        let session = self
            .owned
            .session_store
            .get_session(agent.session_id())
            .ok()?;
        self.owned
            .prompt_state_owner
            .active_prompt_for_agent_snapshot(&session, agent.id())
            .filter(|prompt| prompt.status() == crate::session::PromptStatus::Running)
            .map(|prompt| prompt.id().to_owned())
            .filter(|id| CallerContext::valid_id(id))
    }
}

/// Returns `true` when a view method is an open page's automatic background poll
/// or hide/close teardown call rather than an explicit person open or button press.
pub fn is_background_poll_view_method(method: &str) -> bool {
    matches!(
        method,
        "view_state"
            | "view_changes"
            | "camera_preview_frame"
            | "camera_status"
            | "camera_viewfinder_stop"
    )
}

/// Returns `true` when the view call is an explicit person action (not an open
/// page's automatic background poll or an agent call).
pub fn is_explicit_person_view_call(caller: &ViewCaller<'_>, tool: &str) -> bool {
    matches!(caller, ViewCaller::Owner(_)) && !is_background_poll_view_method(tool)
}

/// Who a view call runs as: the owner's view, or an agent's backend-served view call.
pub enum ViewCaller<'a> {
    Owner(Option<&'a str>),
    Agent(&'a crate::agent::AgentInstance),
    /// The agent's call, after a person approved this exact action: still the agent's
    /// grant and attribution, with the person's authority over routing for this call.
    ApprovedAgent(&'a crate::agent::AgentInstance),
    /// Row 1176: an assistant of the owner on another machine, which the origin kernel vouched
    /// for (`OnBehalfOf.assistant`); `actor` is its context id (`assistant@<origin kernel>`).
    /// `approved` when the person's standing permission covers this exact action.
    RemoteAssistant {
        actor: &'a str,
        approved: bool,
    },
}

impl<'a> ViewCaller<'a> {
    pub fn agent(&self) -> Option<&'a crate::agent::AgentInstance> {
        match self {
            Self::Owner(_) | Self::RemoteAssistant { .. } => None,
            Self::Agent(agent) | Self::ApprovedAgent(agent) => Some(agent),
        }
    }
}

pub fn view_caller(
    binding: &AppViewBinding,
    caller: ViewCaller<'_>,
    turn_id: Option<String>,
) -> CallerContext {
    let operation_id = format!("app-operation-{:016x}", rand::random::<u64>());
    match caller {
        ViewCaller::Owner(room) => CallerContext {
            actor: Actor::Human(binding.owner.clone()),
            room_id: room.map(str::to_owned),
            operation_id,
            task_id: None,
            turn_id: None,
        },
        ViewCaller::RemoteAssistant { actor, .. } => CallerContext {
            actor: Actor::Agent(actor.to_owned()),
            room_id: None,
            operation_id,
            task_id: None,
            turn_id: None,
        },
        ViewCaller::Agent(agent) | ViewCaller::ApprovedAgent(agent) => CallerContext {
            actor: Actor::Agent(agent.id().into()),
            room_id: Some(agent.session_id().into()),
            operation_id,
            task_id: None,
            turn_id,
        },
    }
}

pub fn agent_not_granted() -> AppViewChannelError {
    crate::runtime::app_view_authority::not_granted()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewCallErrorDisposition {
    /// Refused before the App worker ever saw the call; zero effect, safe to retry.
    NotAdmitted,
    /// Rejected by input/method validation, grant check, or the App's own typed error.
    DomainRefusal,
    /// Failed or interrupted after dispatch/execution; side-effect completion is indeterminate.
    AmbiguousExecution,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedViewCallError {
    pub error: AppViewChannelError,
    pub disposition: ViewCallErrorDisposition,
}

/// The App's own error (e.g. CONFLICT from a stale edit) reaches its view;
/// see `app_call_errors` for the kernel's codes.
pub fn app_error_classified(
    error: crate::durable_state::app_tools::AppToolsError,
) -> ClassifiedViewCallError {
    use crate::durable_state::app_tools::AppToolsError;
    use chariox_app_runtime::app_catalog::CatalogError;
    let disposition = match &error {
        AppToolsError::Catalog(CatalogError::Worker(_)) => ViewCallErrorDisposition::DomainRefusal,
        _ => ViewCallErrorDisposition::AmbiguousExecution,
    };
    let (code, message) = crate::runtime::app_call_errors::tool_call_error(&error);
    ClassifiedViewCallError {
        error: view_error(&code, &message),
        disposition,
    }
}

/// One origin per owner and installation keeps each App's web storage apart.
pub fn origin_label(owner: &str, installation: &str) -> String {
    let digest = Sha256::digest(format!("{owner}\0{installation}"));
    format!("a{}", &hex_prefix(&digest)[..24])
}

pub fn hex_prefix(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn coded((code, message): (String, String)) -> AppViewChannelError {
    view_error(&code, &message)
}

pub fn view_error(code: &str, message: &str) -> AppViewChannelError {
    AppViewChannelError {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

/// The tool a view's call runs. A view built for an older generation is stale
/// before its tool is looked up.
pub fn view_call_tool(
    catalog: &chariox_app_runtime::app_outbox::EventCatalog,
    view_generation: u64,
    local: &str,
) -> Result<String, AppViewChannelError> {
    if catalog.generation() != view_generation {
        return Err(view_error(
            "APP_VIEW_STALE",
            "The App was updated; reopen its view",
        ));
    }
    view_tool(catalog.app_catalog(), local)
        .ok_or_else(|| view_error("UNKNOWN_TOOL", "The App declares no such tool"))
}

pub fn view_call_error(error: AppWorkerError) -> AppViewChannelError {
    match error {
        AppWorkerError::Busy => view_error("APP_BUSY", "app_worker_busy; retry after 500 ms"),
        AppWorkerError::Unavailable => view_error("APP_UNAVAILABLE", "The App is not running"),
        error => view_error("APP_ERROR", &error.to_string()),
    }
}

/// A view calls the App's own tools by their local names; the catalog keys
/// them by the installation-namespaced runtime MCP name.
pub fn view_tool(
    catalog: &chariox_app_runtime::app_catalog::AppCatalog,
    local: &str,
) -> Option<String> {
    catalog
        .tools()
        .find(|tool| tool.local_name == local)
        .map(|tool| tool.name.clone())
}

pub fn open_error(message: &str) -> DaemonError {
    DaemonError::AppViewUnavailable {
        message: message.to_owned(),
    }
}

pub fn view_assets(
    view: crate::durable_state::app_view_assets::AppViewAssets,
) -> (String, Vec<AppFrontendAsset>) {
    let engine = base64::engine::general_purpose::STANDARD;
    let assets = view
        .assets
        .into_iter()
        .map(|asset| AppFrontendAsset {
            path: asset.path,
            content_type: asset.content_type.to_owned(),
            body_base64: engine.encode(asset.bytes),
        })
        .collect();
    (view.entry, assets)
}

pub fn browser_recovery_downtime(message: &str) -> bool {
    [
        "browser_debugger_unavailable",
        "browser_cdp_disconnected",
        "browser_controller_lease_lost",
        "browser controller is not leased by Room ",
    ]
    .iter()
    .any(|code| message.contains(code))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn app_open_errors_use_the_existing_nonretryable_request_error_envelope() {
        let error = open_error("This Room has no browser controller available.");
        let projected = crate::transport::kernel_protocol::map_kernel_error(&error);
        assert_eq!(projected.code, "kernel_request_failed");
        assert!(
            !projected.retryable,
            "rejected opens must not be replayed as transport failures"
        );
        assert!(projected
            .message
            .contains("no browser controller available"));
    }

    #[test]
    fn only_busy_view_admission_asks_the_page_to_retry() {
        let busy = view_call_error(AppWorkerError::Busy);
        assert_eq!(busy.code, "APP_BUSY");
        assert_eq!(busy.message, "app_worker_busy; retry after 500 ms");
        let stopped = view_call_error(AppWorkerError::Unavailable);
        assert_eq!(stopped.code, "APP_UNAVAILABLE");
        assert_eq!(stopped.message, "The App is not running");
        for error in [
            AppWorkerError::Identity,
            AppWorkerError::Deadline,
            AppWorkerError::Invalid,
        ] {
            let failed = view_call_error(error);
            assert_eq!(failed.code, "APP_ERROR");
            assert!(!failed.message.contains("retry"));
        }
    }

    #[test]
    fn view_calls_run_as_the_views_owner_in_its_room() {
        let binding = AppViewBinding {
            logical_tab: None,
            owner: "alice".into(),
            installation: "todo".into(),
            generation: 1,
            panel: Default::default(),
        };
        let caller = view_caller(&binding, ViewCaller::Owner(Some("session-1")), None);
        assert!(matches!(&caller.actor, Actor::Human(owner) if owner == "alice"));
        assert_eq!(caller.room_id.as_deref(), Some("session-1"));
        assert!(caller.task_id.is_none() && caller.turn_id.is_none());
    }

    #[test]
    fn view_calls_name_the_apps_own_tools_by_local_name() {
        let root =
            std::env::temp_dir().join(format!("chariox-view-tool-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&root).unwrap();
        let store =
            crate::durable_state::DurableKernelStateStore::open_owned(root.join("kernel.sqlite"))
                .unwrap();
        let catalog = crate::durable_state::app_state::fixture_tool_catalog(&store);
        let catalog = catalog.app_catalog();
        let namespaced = view_tool(catalog, "echo").unwrap();
        assert_ne!(namespaced, "echo");
        assert!(catalog.tool(&namespaced).is_some());
        assert_eq!(view_tool(catalog, "missing"), None);
        // A namespaced name is not a local name.
        assert_eq!(view_tool(catalog, &namespaced), None);
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_view_of_an_older_generation_is_stale_before_its_tool_is_looked_up() {
        let root =
            std::env::temp_dir().join(format!("chariox-view-stale-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&root).unwrap();
        let store =
            crate::durable_state::DurableKernelStateStore::open_owned(root.join("kernel.sqlite"))
                .unwrap();
        let catalog = crate::durable_state::app_state::fixture_tool_catalog(&store);
        let current = catalog.generation();
        assert!(view_call_tool(&catalog, current, "echo").is_ok());
        assert_eq!(
            view_call_tool(&catalog, current, "missing")
                .unwrap_err()
                .code,
            "UNKNOWN_TOOL"
        );
        for tool in ["echo", "missing"] {
            assert_eq!(
                view_call_tool(&catalog, current + 1, tool)
                    .unwrap_err()
                    .code,
                "APP_VIEW_STALE"
            );
        }
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn background_view_polls_are_not_treated_as_explicit_person_presses() {
        let owner = ViewCaller::Owner(None);
        for poll in [
            "view_changes",
            "view_state",
            "camera_preview_frame",
            "camera_status",
            "camera_viewfinder_stop",
        ] {
            assert!(
                is_background_poll_view_method(poll),
                "{poll} must be classified as a background poll"
            );
            assert!(
                !is_explicit_person_view_call(&owner, poll),
                "{poll} must not count as an explicit person press"
            );
        }
        for press in [
            "calendar_list",
            "mail_accounts",
            "camera_viewfinder_start",
            "camera_capture_photo",
            "camera_set_settings",
        ] {
            assert!(
                !is_background_poll_view_method(press),
                "{press} must not be classified as a background poll"
            );
            assert!(
                is_explicit_person_view_call(&owner, press),
                "{press} must count as an explicit person press"
            );
        }
        let remote = ViewCaller::RemoteAssistant {
            actor: "assistant@origin",
            approved: false,
        };
        assert!(!is_explicit_person_view_call(&remote, "calendar_list"));
        assert!(!is_explicit_person_view_call(
            &remote,
            "camera_capture_photo"
        ));
    }

    #[test]
    fn origin_labels_are_stable_dns_labels_per_owner_and_installation() {
        let label = origin_label("user", "app-1");
        assert_eq!(label.len(), 25);
        assert!(label.starts_with('a'));
        assert!(label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
        assert_eq!(label, origin_label("user", "app-1"));
        assert_ne!(label, origin_label("other", "app-1"));
        assert_ne!(label, origin_label("user", "app-2"));
    }
}
