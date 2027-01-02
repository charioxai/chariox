use crate::error::DaemonError;
use crate::runtime::state::KernelRuntimeState;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

use super::*;

#[path = "remote_extension_refresh_result.rs"]
pub mod remote_extension_refresh_result;

/// The relay waits this long beyond the call's own bound for the home's answer.
const AGENTS_RUN_FORWARD_MARGIN: std::time::Duration = std::time::Duration::from_secs(30);

/// A forwarded tool can wait at home for the owner: the 300 s decision, the
/// forward buffer and the relay hops each way.
pub const OWNER_DECISION_FORWARD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(345);

#[cfg(any(test, feature = "test-support"))]
type CapabilityResponsePause = (
    tokio::sync::oneshot::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

#[cfg(any(test, feature = "test-support"))]
static CAPABILITY_RESPONSE_PAUSES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<usize, CapabilityResponsePause>>,
> = std::sync::LazyLock::new(Default::default);

#[cfg(any(test, feature = "test-support"))]
static CAPABILITY_PUSH_LOCK_OBSERVERS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<usize, tokio::sync::oneshot::Sender<bool>>>,
> = std::sync::LazyLock::new(Default::default);

#[cfg(any(test, feature = "test-support"))]
static FORWARDED_META_REQUEST_PAUSES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<usize, CapabilityResponsePause>>,
> = std::sync::LazyLock::new(Default::default);

impl KernelRuntimeState {
    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_forwarded_meta_request_for_test(
        &self,
        entered: tokio::sync::oneshot::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        FORWARDED_META_REQUEST_PAUSES.lock().unwrap().insert(
            std::sync::Arc::as_ptr(&self.app) as usize,
            (entered, release),
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    fn pause_forwarded_meta_request_before_dispatch_for_test(&self) {
        let pause = FORWARDED_META_REQUEST_PAUSES
            .lock()
            .unwrap()
            .remove(&(std::sync::Arc::as_ptr(&self.app) as usize));
        if let Some((entered, release)) = pause {
            let _ = entered.send(());
            match release.recv_timeout(std::time::Duration::from_secs(30)) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    panic!("forwarded meta request test barrier timed out");
                }
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_capability_response_before_apply_for_test(
        &self,
        entered: tokio::sync::oneshot::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        CAPABILITY_RESPONSE_PAUSES.lock().unwrap().insert(
            std::sync::Arc::as_ptr(&self.app) as usize,
            (entered, release),
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_capability_response_pause_for_test(&self) {
        CAPABILITY_RESPONSE_PAUSES
            .lock()
            .unwrap()
            .remove(&(std::sync::Arc::as_ptr(&self.app) as usize));
        CAPABILITY_PUSH_LOCK_OBSERVERS
            .lock()
            .unwrap()
            .remove(&(std::sync::Arc::as_ptr(&self.app) as usize));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn observe_capability_push_lock_for_test(
        &self,
        observer: tokio::sync::oneshot::Sender<bool>,
    ) {
        CAPABILITY_PUSH_LOCK_OBSERVERS
            .lock()
            .unwrap()
            .insert(std::sync::Arc::as_ptr(&self.app) as usize, observer);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn take_capability_push_lock_observer_for_test(
        &self,
    ) -> Option<tokio::sync::oneshot::Sender<bool>> {
        CAPABILITY_PUSH_LOCK_OBSERVERS
            .lock()
            .unwrap()
            .remove(&(std::sync::Arc::as_ptr(&self.app) as usize))
    }

    #[cfg(any(test, feature = "test-support"))]
    fn pause_capability_response_before_apply(&self) {
        let pause = CAPABILITY_RESPONSE_PAUSES
            .lock()
            .unwrap()
            .remove(&(std::sync::Arc::as_ptr(&self.app) as usize));
        if let Some((entered, release)) = pause {
            let _ = entered.send(());
            match release.recv_timeout(std::time::Duration::from_secs(30)) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    panic!("capability response application barrier timed out");
                }
            }
        }
    }

    pub async fn try_dispatch_remote_meta_runtime_tool_call(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<Option<crate::transport::runtime_tools::RuntimeToolResult>, DaemonError> {
        let Some(remote_context) = self.leased_forward_context(provider_run).await? else {
            return Ok(None);
        };
        // Event tools may wait at home for an owner decision.
        let min_response_timeout = if tool_name == "chariox.jobs.run" {
            OWNER_DECISION_FORWARD_TIMEOUT
                + std::time::Duration::from_secs(
                    arguments["wait_s"].as_u64().unwrap_or_default().min(600),
                )
        } else if crate::transport::runtime_tools::canonical_agent_event_tool_name(tool_name)
            .is_some()
        {
            OWNER_DECISION_FORWARD_TIMEOUT
        } else {
            Default::default()
        };
        let forwarded_tool_name = if tool_name
            == crate::transport::runtime_tools::META_TURN_BLOB_TOOL
            && self.room_agent_tools_enabled()
        {
            "chariox.history.read"
        } else {
            tool_name
        };
        self.forward_meta_runtime_tool(
            remote_context,
            forwarded_tool_name,
            arguments,
            min_response_timeout,
        )
        .await
        .map(Some)
    }

    /// A leased caller's `chariox.agents.run` belongs to the home room, task ledger and parent
    /// tree: the call is forwarded and blocks at home until its workers answer.
    pub async fn try_forward_leased_agents_run(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        arguments: serde_json::Value,
    ) -> Result<Option<crate::transport::runtime_tools::RuntimeToolResult>, DaemonError> {
        let Some(remote_context) = self.leased_forward_context(provider_run).await? else {
            return Ok(None);
        };
        let Some(arguments) =
            self.arguments_with_home_origin(provider_run, &remote_context, &arguments)?
        else {
            return Ok(Some(crate::transport::runtime_tools::RuntimeToolResult {
                ok: false,
                payload: serde_json::json!({
                    "error": "origin_prompt_id is not this running turn's; use the exact id from this turn's hidden context"
                }),
            }));
        };
        self.forward_meta_runtime_tool(
            remote_context,
            crate::transport::runtime_tools::AGENTS_RUN_TOOL,
            arguments,
            crate::transport::runtime_tools::AGENTS_RUN_MAX_WAIT + AGENTS_RUN_FORWARD_MARGIN,
        )
        .await
        .map(Some)
    }

    /// The call's arguments with the leased turn's home prompt as origin; `None` when the origin
    /// is not the worker's running turn. The worker and home allocate different prompt IDs, so
    /// the worker's turn is validated before it is translated to the leased home turn.
    fn arguments_with_home_origin(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        remote_context: &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        arguments: &serde_json::Value,
    ) -> Result<Option<serde_json::Value>, DaemonError> {
        let worker_origin = arguments
            .get("origin_prompt_id")
            .and_then(serde_json::Value::as_str);
        let origin_is_current = match provider_run.agent_instance_id().zip(worker_origin) {
            Some((agent_id, prompt_id)) => self.agent_message_sender_prompt_is_running(
                provider_run.session_id(),
                agent_id,
                prompt_id,
            )?,
            None => false,
        };
        let Some(home_prompt_id) = remote_context.home_prompt_id.as_deref() else {
            return Ok(None);
        };
        if !origin_is_current {
            return Ok(None);
        }
        let mut translated = arguments.clone();
        translated["origin_prompt_id"] = serde_json::json!(home_prompt_id);
        Ok(Some(translated))
    }

    /// The home-bound context of a leased worker run, or `None` when local.
    pub async fn leased_forward_context(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
    ) -> Result<Option<crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext>, DaemonError>
    {
        let workspace_context = self
            .workspace_live_sync_workspace_for_provider_run(provider_run)
            .await?;
        let remote_context = self
            .with_app_side_effect(|app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .leased_workspace_live_sync_context_for_provider_run(
                        provider_run.id(),
                        workspace_context.identity.clone(),
                    )
            })
            .await;
        Ok(remote_context)
    }

    pub async fn forward_meta_runtime_tool(
        &self,
        remote_context: crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        tool_name: &str,
        arguments: serde_json::Value,
        min_response_timeout: std::time::Duration,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        // Home may call back into this worker while handling the forwarded
        // tool. Snapshot configuration under the app lock, then release it
        // before waiting for the relay round trip.
        let config = self.config_snapshot().await;
        let home_kernel_id = remote_context.home_kernel_id.clone();
        let response = self
            .send_worker_home_runtime_request(
                &config,
                &home_kernel_id,
                RelayPeerRequest::ForwardMetaRuntimeTool {
                    context: remote_context,
                    tool_name: tool_name.to_string(),
                    arguments,
                },
                std::time::Duration::from_millis(config.relay_request_timeout_ms)
                    .max(min_response_timeout),
            )
            .await?;
        match response {
            RelayPeerResponse::MetaRuntimeToolHandled { result } => Ok(result),
            other => Err(DaemonError::LocalTransport {
                operation: "forward leased metaagent runtime tool",
                message: format!("unexpected forwarded metaagent response: {other:?}"),
            }),
        }
    }

    pub(super) fn note_forwarded_tool_continued_after_message(
        &self,
        leased_agent_id: &str,
        worker_provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        let projected_run = crate::provider::projected_leased_provider_run_id(
            leased_agent_id,
            worker_provider_run_id,
        );
        self.owned
            .durable_state_store
            .continued_after_message(&projected_run, |_| Ok(true))
    }

    pub async fn dispatch_forwarded_meta_runtime_tool_call(
        &self,
        context: crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        tool_name: String,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.with_app_side_effect(|_| self.authorize_forwarded_workspace_context(&context))
            .await?;
        #[cfg(any(test, feature = "test-support"))]
        self.pause_forwarded_meta_request_before_dispatch_for_test();
        self.with_app_side_effect(|_| self.authorize_forwarded_workspace_context(&context))
            .await?;
        self.note_forwarded_tool_continued_after_message(
            &context.leased_agent_id,
            &context.worker_provider_run_id,
        )?;
        if crate::transport::runtime_tools::canonical_credential_tool_name(&tool_name)
            == Some(crate::transport::runtime_tools::REQUEST_POPUP_TOOL)
        {
            let args: crate::transport::runtime_tools::RequestPopupArgs =
                serde_json::from_value(arguments).map_err(|error| DaemonError::LocalTransport {
                    operation: "runtime_tool_request_popup",
                    message: format!("invalid tool arguments: {error}"),
                })?;
            if args.wait != Some(false) || context.home_prompt_id.is_none() {
                return Err(crate::durable_state::agent_lifecycle::error(
                    "forwarded question requires wait:false and a running home prompt",
                ));
            }
            return self
                .dispatch_popup_for_agent(
                    &context.home_session_id,
                    &context.home_agent_id,
                    None,
                    args,
                )
                .await;
        }
        if let Some(name) =
            crate::transport::runtime_tools::canonical_agent_event_tool_name(&tool_name)
        {
            return self
                .dispatch_leased_agent_event_tool(&context, name, arguments)
                .await;
        }
        // A10: room tools of a leased agent act with its lease-verified origin.
        let run = crate::provider::projected_leased_provider_run_id(
            &context.leased_agent_id,
            &context.worker_provider_run_id,
        );
        if matches!(
            tool_name.as_str(),
            super::super::resource_register::RECORD
                | super::super::resource_register::LIST
                | super::super::resource_register::SET_REVOKE
                | super::super::resource_register::REVOKE
        ) {
            // Resource provenance must survive forwarding even when Room tools
            // are disabled. The peer admission above owns this origin.
            let mut state = self.clone();
            state.room_provider_origin = Some((context.home_agent_id.clone(), run.clone()));
            return state
                .resource_register_for_run(&run, &tool_name, arguments)
                .await;
        }
        self.with_room_provider_origin(Some(&context.home_agent_id), Some(&run))
            .dispatch_forwarded_meta_runtime_tool_call_for_agent(
                &context.home_session_id,
                &context.home_agent_id,
                &tool_name,
                arguments,
            )
            .await
    }

    pub async fn try_dispatch_remote_capability_runtime_tool_call(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<Option<crate::transport::runtime_tools::RuntimeToolResult>, DaemonError> {
        crate::transport::runtime_tools::validate_extension_tool_arguments(tool_name, &arguments)
            .map_err(|_| DaemonError::LocalTransport {
            operation: "forward extension arguments",
            message: "invalid extension arguments; skills are instructions and have no grant path"
                .into(),
        })?;
        let workspace_context = self
            .workspace_live_sync_workspace_for_provider_run(provider_run)
            .await?;
        let remote_context = self
            .with_app_side_effect(|app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .leased_workspace_live_sync_context_for_provider_run(
                        provider_run.id(),
                        workspace_context.identity.clone(),
                    )
            })
            .await;
        let Some(remote_context) = remote_context else {
            return Ok(None);
        };
        if !workspace_context.valid {
            return Ok(Some(workspace_live_sync_workspace_identity_rejected(
                &workspace_context,
            )));
        }
        let mut forwarded_arguments = arguments.clone();
        let skill_tool = matches!(
            crate::transport::runtime_tools::canonical_skill_tool_name(tool_name),
            Some(
                crate::transport::runtime_tools::LIST_SKILLS_TOOL
                    | crate::transport::runtime_tools::LOAD_SKILL_TOOL
                    | crate::transport::runtime_tools::MANAGE_SKILLS_TOOL
            )
        );
        if skill_tool
            || crate::transport::runtime_tools::canonical_agent_messaging_tool_name(tool_name)
                == Some(crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL)
        {
            let Some(translated) =
                self.arguments_with_home_origin(provider_run, &remote_context, &arguments)?
            else {
                // The leased agent's running turn on this worker is the one it can retry from.
                let given = arguments
                    .get("origin_prompt_id")
                    .and_then(serde_json::Value::as_str);
                let current = match provider_run.agent_instance_id() {
                    Some(agent) => self
                        .running_agent_message_sender_prompt(provider_run.session_id(), agent)?
                        .filter(|current| Some(current.as_str()) != given),
                    None => None,
                };
                return Ok(Some(origin_rejected(skill_tool, current.as_deref())));
            };
            forwarded_arguments = translated;
        }
        let config = self.config_snapshot().await;
        let mut original_response = None;
        let refresh = async {
            for attempt in 0..3 {
                let revision = self
                    .owned
                    .provider_store
                    .get_run(provider_run.id())?
                    .remote_extension_manifest_revision();
                // Home may call back into this worker to install a grant. Do not
                // hold the worker app mutex across that outbound request.
                let response =
                    self.send_worker_home_runtime_request(
                        &config,
                        &remote_context.home_kernel_id,
                        RelayPeerRequest::ForwardCapabilityRuntimeTool {
                            context: remote_context.clone(),
                            tool_name: if attempt == 0 {
                                tool_name.to_string()
                            } else {
                                // Refresh must stay read-only: never replay the
                                // original mutation after a revision conflict.
                                crate::transport::runtime_tools::LIST_SESSION_AGENTS_TOOL.to_string()
                            },
                            arguments: if attempt == 0 {
                                forwarded_arguments.clone()
                            } else {
                                serde_json::json!({})
                            },
                        },
                        std::time::Duration::from_millis(config.relay_request_timeout_ms),
                    )
                    .await?;
                let RelayPeerResponse::CapabilityRuntimeToolHandled {
                    result,
                    remote_extension_manifest,
                } = response
                else {
                    return Err(DaemonError::LocalTransport {
                        operation: "forward leased capability runtime tool",
                        message: format!("unexpected forwarded capability response: {response:?}"),
                    });
                };
                if original_response.is_none() {
                    original_response = Some(result);
                }
                #[cfg(any(test, feature = "test-support"))]
                self.pause_capability_response_before_apply();
                let applied = self
                    .with_app_side_effect(|_| {
                        let updated = self
                            .owned
                            .provider_store
                            .compare_update_run_remote_extension_manifest(
                                provider_run.id(),
                                revision,
                                remote_extension_manifest,
                            )?;
                        if let Some(updated) = updated {
                            self.owned.provider_run_projection.update(updated);
                            Ok::<_, DaemonError>(true)
                        } else {
                            Ok(false)
                        }
                    })
                    .await?;
                if applied {
                    break;
                }
                // An intervening push invalidates the response snapshot, even if
                // its contents later become equal again. Refresh with a read-only
                // request; never replay the original tool's side effects.
                if attempt == 2 {
                    return Err(DaemonError::LocalTransport {
                        operation: "refresh forwarded capability manifest",
                        message: "original tool completed, but concurrent manifest updates prevented refresh; original tool was not replayed".to_string(),
                    });
                }
            }
            Ok::<_, DaemonError>(())
        }.await;
        let result =
            remote_extension_refresh_result::preserve_original_result(original_response, refresh)?;
        Ok(Some(result))
    }

    pub async fn dispatch_forwarded_capability_runtime_tool_call(
        &self,
        context: crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        tool_name: String,
        arguments: serde_json::Value,
    ) -> Result<
        (
            crate::transport::runtime_tools::RuntimeToolResult,
            crate::extension::RemoteExtensionManifest,
        ),
        DaemonError,
    > {
        self.with_app_side_effect(|_| {
            self.authorize_forwarded_capability_tool_context(&context, &tool_name)?;
            if crate::transport::runtime_tools::canonical_agent_messaging_tool_name(&tool_name)
                != Some(crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL)
            {
                self.note_forwarded_tool_continued_after_message(
                    &context.leased_agent_id,
                    &context.worker_provider_run_id,
                )?;
            }
            // Agent messages retain the exact home-turn origin contract.
            if (crate::transport::runtime_tools::canonical_agent_messaging_tool_name(&tool_name)
                == Some(crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL)
                || matches!(
                    crate::transport::runtime_tools::canonical_skill_tool_name(&tool_name),
                    Some(
                        crate::transport::runtime_tools::LIST_SKILLS_TOOL
                            | crate::transport::runtime_tools::LOAD_SKILL_TOOL
                            | crate::transport::runtime_tools::MANAGE_SKILLS_TOOL
                    )
                ))
                && context.home_prompt_id.is_none()
            {
                return Err(DaemonError::LocalTransport {
                    operation: "dispatch forwarded agent message",
                    message: "sender prompt or leased worker binding is no longer current".into(),
                });
            }
            Ok(())
        })
        .await?;
        // Internal provider delivery ACKs enter only through the authenticated
        // worker forwarding path; they are never exposed as a model/client tool.
        let result = if tool_name == super::super::skills_dispatch::LEASED_SKILL_DELIVERY_ACK {
            self.with_app_side_effect(|_| {
                super::super::skills_dispatch::acknowledge_leased_delivery(
                    self, &context, arguments,
                )
            })
            .await?
        } else if tool_name == crate::skill::leased_composer::PREPARE_LEASED_SKILL_TURN {
            self.with_app_side_effect(|_| {
                super::super::skills_dispatch::prepare_composer_turn(self, &context, arguments)
            })
            .await?
        } else {
            // A10: a leased sender acts with its lease-verified origin, as a local
            // provider turn does.
            let run = crate::provider::projected_leased_provider_run_id(
                &context.leased_agent_id,
                &context.worker_provider_run_id,
            );
            self.with_room_provider_origin(Some(&context.home_agent_id), Some(&run))
                .dispatch_capability_runtime_tool_call_for_agent(
                    &context.home_session_id,
                    &context.home_agent_id,
                    &tool_name,
                    arguments,
                )
                .await?
        };
        let agent = self.owned.agent_store.get_agent(&context.home_agent_id)?;
        let manifest = self.remote_extension_manifest_for_agent(&agent)?;
        Ok((result, manifest))
    }

    pub async fn dispatch_capability_runtime_tool_call(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let Some(agent_id) = provider_run.agent_instance_id().map(str::to_string) else {
            return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                ok: false,
                payload: serde_json::json!({
                    "error": "capability tools require an agent-scoped provider run"
                }),
            });
        };
        let session_id = provider_run.session_id().to_string();
        // MP-11 SB-03: retain the authenticated run across capability waits.
        let state = self
            .with_room_provider_origin(provider_run.agent_instance_id(), Some(provider_run.id()));
        state.authorize_current_external_command()?;
        let result = state
            .dispatch_capability_runtime_tool_call_for_agent(
                &session_id,
                &agent_id,
                tool_name,
                arguments,
            )
            .await?;
        Ok(result)
    }

    async fn dispatch_capability_runtime_tool_call_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        // MD-4: inactive registrations must not reserve their large futures for a read/message.
        match tool_name {
            crate::transport::runtime_tools::LIST_SKILLS_TOOL
            | crate::transport::runtime_tools::LOAD_SKILL_TOOL
            | crate::transport::runtime_tools::MANAGE_SKILLS_TOOL => {
                Box::pin(self.handle_skill_runtime_tool(&session, &agent, tool_name, arguments))
                    .await
            }
            crate::transport::runtime_tools::OWNER_VIEW_TOOL => {
                self.owner_view_runtime_tool(&session, &agent, arguments)
            }
            // The stored session has no agents and no prompt state: the activity and
            // liveness these tools report are read from the projected room.
            crate::transport::runtime_tools::LIST_SESSION_AGENTS_TOOL => self
                .handle_list_session_agents_runtime_tool(
                    &self
                        .owned
                        .session_snapshot_without_projection_update(session_id)?,
                    &agent,
                    &arguments,
                ),
            crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL => Ok(self
                .handle_get_session_agent_runtime_tool(
                    &self
                        .owned
                        .session_snapshot_without_projection_update(session_id)?,
                    &agent,
                    arguments,
                )),
            crate::transport::runtime_tools::PEEK_AGENT_TOOL
            | crate::transport::runtime_tools::READ_AGENT_ENTRY_TOOL => {
                Box::pin(
                    self.handle_agent_peek_runtime_tool(
                        &self
                            .owned
                            .session_snapshot_without_projection_update(session_id)?,
                        &agent,
                        tool_name,
                        arguments,
                    ),
                )
                .await
            }
            crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL => {
                Box::pin(self.handle_send_agent_message_runtime_tool(&session, &agent, arguments))
                    .await
            }
            crate::transport::runtime_tools::PROMOTE_AGENT_MESSAGE_TOOL => {
                Box::pin(
                    self.handle_promote_agent_message_runtime_tool(&session, &agent, arguments),
                )
                .await
            }
            crate::transport::runtime_tools::LIST_EXTENSIONS_TOOL => {
                self.handle_list_extensions_runtime_tool(&session, &agent, arguments)
            }
            crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL => {
                Box::pin(
                    self.handle_request_extension_runtime_tool(
                        &session, &agent, session_id, arguments,
                    ),
                )
                .await
            }
            crate::transport::runtime_tools::REGISTER_MCP_TOOL => {
                Box::pin(self.handle_register_mcp_runtime_tool(&session, &agent, arguments)).await
            }
            crate::transport::runtime_tools::REGISTER_ENVIRONMENT_TOOL => {
                Box::pin(self.handle_register_environment_runtime_tool(&session, &agent, arguments))
                    .await
            }
            crate::transport::runtime_tools::REGISTER_SCRIPT_PATH_TOOL => {
                Box::pin(self.handle_register_script_path_runtime_tool(&session, &agent, arguments))
                    .await
            }
            crate::transport::runtime_tools::REGISTER_CONNECTOR_PATH_TOOL => {
                Box::pin(
                    self.handle_register_connector_path_runtime_tool(&session, &agent, arguments),
                )
                .await
            }
            crate::transport::runtime_tools::REGISTER_CONNECTOR_ADAPTER_PATH_TOOL => {
                Box::pin(self.handle_register_connector_adapter_path_runtime_tool(
                    &session, &agent, arguments,
                ))
                .await
            }
            _ => Err(DaemonError::LocalTransport {
                operation: "dispatch_capability_runtime_tool_call",
                message: format!("unknown capability runtime tool `{tool_name}`"),
            }),
        }
    }
}

fn origin_rejected(
    skill_tool: bool,
    current: Option<&str>,
) -> crate::transport::runtime_tools::RuntimeToolResult {
    crate::transport::runtime_tools::RuntimeToolResult {
        ok: false,
        payload: serde_json::json!({
            "error": if skill_tool {
                match current {
                    // Row 1274: the leased agent's own running turn on this worker.
                    Some(current) => crate::runtime::state::earlier_turn_id_refusal(
                        "skill tool belongs to an earlier turn",
                        current,
                    ),
                    None => "skill tool belongs to a different or finished turn; use the current prompt_id"
                        .to_string(),
                }
            } else {
                crate::runtime::state::agent_lifecycle_runtime::sender_turn_refusal(current)
            }
        }),
    }
}

#[cfg(test)]
mod origin_rejection_tests {
    use super::origin_rejected;

    #[test]
    fn origin_rejected_cases() {
        // MP-08 / MP-10 / MP-11: a stale origin on a leased skill tool must not be
        // reported as a rejected agent message, or the agent cannot recover.
        {
            eprintln!("case: leased_skill_tool_origin_rejection_names_the_current_prompt");
            let skill = origin_rejected(true, Some("prompt-now")).payload["error"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(
                skill.contains("skill tool")
                    && skill.contains("Retry with origin_prompt_id `prompt-now`")
            );
            let ended = origin_rejected(true, None).payload["error"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(ended.contains("skill tool") && ended.contains("current prompt_id"));
            // Row 30: a leased agent's stale message names its current turn and the retry, as on home.
        }
        {
            eprintln!(
                "case: leased_agent_message_origin_rejection_names_the_current_turn_and_the_retry"
            );
            let stale = origin_rejected(false, Some("prompt-now")).payload["error"]
                .as_str()
                .unwrap()
                .to_string();
            assert_eq!(stale, "stale sender turn. The current turn is `prompt-now`. Retry send_agent_message with origin_prompt_id set to `prompt-now`.");
            let ended = origin_rejected(false, None).payload["error"]
                .as_str()
                .unwrap()
                .to_string();
            assert_eq!(ended, "sender has no running turn. Send the message from a running turn using the origin_prompt_id supplied for that turn.");
        }
    }
}
