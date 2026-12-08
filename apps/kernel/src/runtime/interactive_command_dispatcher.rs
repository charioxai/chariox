use std::future::Future;
use std::pin::Pin;

use crate::error::DaemonError;
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::agent_actor::AgentRuntime;
use crate::runtime::agent_control_executor::execute_agent_control_request;
use crate::runtime::command::{command_caller_user_id, KernelCommand};
use crate::runtime::session_actor::{SessionActor, SessionRuntime};
use crate::runtime::state::KernelRuntimeState;

type InteractiveCommandFuture<'a> =
    Pin<Box<dyn Future<Output = Result<LocalDaemonResponse, DaemonError>> + Send + 'a>>;

pub(crate) fn is_interactive_command(request: &LocalDaemonRequest) -> bool {
    SessionActor::is_session_interactive_command(request)
        || matches!(
            request,
            LocalDaemonRequest::RespondToHandoff(_)
                | LocalDaemonRequest::GetAgentSettings(_)
                | LocalDaemonRequest::CopyProviderAccountFromKernel(_)
                | LocalDaemonRequest::GrantAgentExtension(_)
                | LocalDaemonRequest::MoveAgentToRemote(_)
                | LocalDaemonRequest::MoveAgentToLocal(_)
                | LocalDaemonRequest::SyncRemoteExtensionManifest(_)
                | LocalDaemonRequest::ListHomeExtensionAudit(_)
                | LocalDaemonRequest::RevokeAgentExtension(_)
                | LocalDaemonRequest::SubmitPrompt(_)
                | LocalDaemonRequest::SubmitPrompts(_)
                | LocalDaemonRequest::CancelActivePrompt(_)
                | LocalDaemonRequest::CancelAgentTask(_)
                | LocalDaemonRequest::CancelAgentWake(_)
                | LocalDaemonRequest::CancelAgentWait(_)
                | LocalDaemonRequest::SteerQueuedPrompt(_)
                | LocalDaemonRequest::SteerActivePrompt(_)
                | LocalDaemonRequest::CancelQueuedPrompt(_)
                | LocalDaemonRequest::UpdateQueuedPrompt(_)
        )
}

// MP-08 / MP-10 / MP-11: allocate only the selected operation. An async match
// stores its largest branch in every caller, including unrelated owner controls.
pub(crate) fn dispatch_interactive_command<'a>(
    session_runtime: &'a SessionRuntime,
    agent_runtime: &'a AgentRuntime,
    runtime_state: &KernelRuntimeState,
    command: KernelCommand,
    request: LocalDaemonRequest,
) -> InteractiveCommandFuture<'a> {
    let runtime_state = runtime_state.with_kernel_command_authority(&command, &request);
    if let LocalDaemonRequest::CreateSession(mut inner) = request {
        return boxed_interactive_handler(move || async move {
            // The selection is checked before anything is saved: a refused request changes nothing.
            let explicit_defaults = inner.agent_defaults.clone();
            inner.agent_defaults = runtime_state.seed_session_agent_defaults(inner.agent_defaults);
            // A plain session with no agent selection must never depend on provider sign-in or catalogs.
            let has_explicit_agent_selection =
                has_explicit_agent_selection(explicit_defaults.as_ref());
            let pending_catalog = if has_explicit_agent_selection
                && inner.kernel_ref.is_none()
                && inner.slice_ref.is_none()
            {
                let (resolved, pending) = runtime_state
                    .prepare_new_session_defaults(&inner.owner_user_id, inner.agent_defaults)?;
                inner.agent_defaults = resolved;
                pending
            } else {
                if !has_explicit_agent_selection {
                    if let Some(defaults) = inner.agent_defaults.as_mut() {
                        if !is_explicit_selection_value(defaults.model.as_deref()) {
                            defaults.model = None;
                        }
                        if !is_explicit_selection_value(defaults.effort.as_deref()) {
                            defaults.effort = None;
                        }
                        if !is_explicit_selection_value(defaults.service_tier.as_deref()) {
                            defaults.service_tier = None;
                        }
                        if !is_explicit_selection_value(defaults.account_profile.as_deref()) {
                            defaults.account_profile = None;
                        }
                    }
                }
                None
            };
            if has_explicit_agent_selection {
                if let Some(mut defaults) = explicit_defaults {
                    let requested_default_model = defaults
                        .model
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|value| value == "default");
                    // The saved default is the catalog id the name resolved to, not the name typed.
                    if defaults.model.is_some() {
                        defaults.model = inner
                            .agent_defaults
                            .as_ref()
                            .and_then(|resolved| resolved.model.clone());
                    }
                    runtime_state
                        .persist_provider_launch_defaults(&defaults, requested_default_model)
                        .await?;
                }
            }
            if let Some(pending) = pending_catalog {
                runtime_state.start_pending_session_catalog_load(pending);
            }
            session_runtime
                .dispatch_session_command(command, LocalDaemonRequest::CreateSession(inner))
                .await
        });
    }
    if SessionActor::is_session_interactive_command(&request) {
        return boxed_interactive_handler(move || {
            session_runtime.dispatch_session_command(command, request)
        });
    }
    match request {
        LocalDaemonRequest::GetAgentSettings(request) => {
            boxed_interactive_handler(move || async move {
                runtime_state.read_agent_settings(
                    &command_caller_user_id(&command),
                    command.caller.metaagent_id.as_deref(),
                    request,
                )
            })
        }
        LocalDaemonRequest::CopyProviderAccountFromKernel(request) => {
            boxed_interactive_handler(move || async move {
                runtime_state
                    .copy_provider_account_from_kernel(&command, request)
                    .await
                    .map(crate::provider_account_copy::ProviderAccountCopyOutcome::into_response)
            })
        }
        LocalDaemonRequest::RespondToHandoff(request) => {
            boxed_interactive_handler(move || async move {
                let outcome = runtime_state.respond_to_handoff(&command, request).await?;
                Ok(LocalDaemonResponse::HandoffResolved { outcome })
            })
        }
        request @ (LocalDaemonRequest::GrantAgentExtension(_)
        | LocalDaemonRequest::MoveAgentToRemote(_)
        | LocalDaemonRequest::MoveAgentToLocal(_)
        | LocalDaemonRequest::SyncRemoteExtensionManifest(_)
        | LocalDaemonRequest::ListHomeExtensionAudit(_)
        | LocalDaemonRequest::RevokeAgentExtension(_)) => {
            boxed_interactive_handler(move || async move {
                let caller_user_id = command_caller_user_id(&command);
                execute_agent_control_request(&runtime_state, &caller_user_id, request).await
            })
        }
        LocalDaemonRequest::SubmitPrompt(request) => {
            boxed_interactive_handler(move || async move {
                agent_runtime
                    .dispatch_prompt_submit(&command, request)
                    .await
            })
        }
        LocalDaemonRequest::SubmitPrompts(request) => {
            boxed_interactive_handler(move || async move {
                agent_runtime
                    .dispatch_prompt_submit_batch(&command, request)
                    .await
            })
        }
        LocalDaemonRequest::CancelActivePrompt(request) => {
            boxed_interactive_handler(move || async move {
                agent_runtime
                    .dispatch_prompt_cancel(&command, request)
                    .await
            })
        }
        LocalDaemonRequest::CancelAgentTask(request) => {
            boxed_interactive_handler(move || async move {
                runtime_state
                    .cancel_owner_agent_task(&command, request)
                    .await
            })
        }
        LocalDaemonRequest::CancelAgentWake(request) => {
            boxed_interactive_handler(move || async move {
                runtime_state
                    .cancel_owner_agent_wake(&command, request)
                    .await
            })
        }
        LocalDaemonRequest::CancelAgentWait(request) => {
            boxed_interactive_handler(move || async move {
                runtime_state
                    .cancel_owner_agent_wait(&command, request)
                    .await
            })
        }
        LocalDaemonRequest::SteerActivePrompt(request) => {
            boxed_interactive_handler(move || async move {
                agent_runtime
                    .dispatch_prompt_steer_active(&command, request)
                    .await
            })
        }
        LocalDaemonRequest::SteerQueuedPrompt(request) => {
            boxed_interactive_handler(move || async move {
                agent_runtime
                    .dispatch_prompt_steer_queued(&command, request)
                    .await
            })
        }
        LocalDaemonRequest::CancelQueuedPrompt(request) => {
            boxed_interactive_handler(move || async move {
                agent_runtime
                    .dispatch_prompt_cancel_queued(&command, request)
                    .await
            })
        }
        LocalDaemonRequest::UpdateQueuedPrompt(request) => {
            boxed_interactive_handler(move || async move {
                agent_runtime
                    .dispatch_prompt_update_queued(&command, request)
                    .await
            })
        }
        _ => boxed_interactive_handler(move || async move {
            Err(DaemonError::LocalTransport {
                operation: "route interactive kernel command",
                message: format!(
                    "unsupported interactive command `{}` reached the explicit interactive router",
                    command.command_type,
                ),
            })
        }),
    }
}

// Keep construction/copies of large operation futures off the dispatcher's
// stack; authority is still scoped before selecting and executing the handler.
#[inline(never)]
fn boxed_interactive_handler<'a, F, Fut>(make: F) -> InteractiveCommandFuture<'a>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<LocalDaemonResponse, DaemonError>> + Send + 'a,
{
    Box::pin(make())
}

fn is_explicit_selection_value(value: Option<&str>) -> bool {
    value
        .map(str::trim)
        .is_some_and(|value| !value.is_empty() && value != "default")
}

fn has_explicit_agent_selection(defaults: Option<&crate::session::SessionAgentDefaults>) -> bool {
    defaults.is_some_and(|defaults| {
        is_explicit_selection_value(Some(defaults.provider.as_str()))
            || is_explicit_selection_value(defaults.model.as_deref())
            || is_explicit_selection_value(defaults.effort.as_deref())
            || is_explicit_selection_value(defaults.service_tier.as_deref())
            || is_explicit_selection_value(defaults.account_profile.as_deref())
    })
}
