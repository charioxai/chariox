// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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

pub fn is_interactive_command(request: &LocalDaemonRequest) -> bool {
    SessionActor::is_session_interactive_command(request)
        || matches!(
            request,
            LocalDaemonRequest::RespondToHandoff(_)
                | LocalDaemonRequest::Assistants(_)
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
pub fn dispatch_interactive_command<'a>(
    session_runtime: &'a SessionRuntime,
    agent_runtime: &'a AgentRuntime,
    runtime_state: &KernelRuntimeState,
    command: KernelCommand,
    request: LocalDaemonRequest,
) -> InteractiveCommandFuture<'a> {
    let runtime_state = runtime_state.with_kernel_command_authority(&command, &request);
    if let LocalDaemonRequest::CreateSession(inner) = request {
        return boxed_interactive_handler(move || {
            create_session(session_runtime, runtime_state, command, inner)
        });
    }
    if let LocalDaemonRequest::Assistants(inner) = request {
        return boxed_interactive_handler(move || {
            assistants(session_runtime, runtime_state, command, inner)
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

/// A Room as `CreateSession` makes it: the selection is checked before anything is saved, so a
/// refused request changes nothing. Assistants' threads are made here too.
async fn create_session(
    session_runtime: &SessionRuntime,
    runtime_state: KernelRuntimeState,
    command: KernelCommand,
    mut inner: crate::session::CreateSessionRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    // The selection is checked before anything is saved: a refused request changes nothing.
    let explicit_defaults = inner.agent_defaults.clone();
    inner.agent_defaults = runtime_state.seed_session_agent_defaults(inner.agent_defaults);
    // A plain session with no agent selection must never depend on provider sign-in or catalogs.
    let has_explicit_agent_selection = has_explicit_agent_selection(explicit_defaults.as_ref());
    let pending_catalog = if has_explicit_agent_selection
        && inner.kernel_ref.is_none()
        && inner.slice_ref.is_none()
    {
        let (resolved, pending) = runtime_state
            .prepare_new_session_defaults(&inner.owner_user_id, inner.agent_defaults)
            .await?;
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
            let clear_effort_when_none = defaults.effort.is_none()
                && inner
                    .agent_defaults
                    .as_ref()
                    .is_some_and(|resolved| resolved.model.is_some() && resolved.effort.is_none());
            // The saved default is the catalog id the name resolved to, not the name typed.
            if defaults.model.is_some() {
                defaults.model = inner
                    .agent_defaults
                    .as_ref()
                    .and_then(|resolved| resolved.model.clone());
            }
            runtime_state
                .persist_provider_launch_defaults(
                    &defaults,
                    requested_default_model,
                    clear_effort_when_none,
                )
                .await?;
        }
    }
    if let Some(pending) = pending_catalog {
        runtime_state.start_pending_session_catalog_load(pending);
    }
    session_runtime
        .dispatch_session_command(command, LocalDaemonRequest::CreateSession(inner))
        .await
}

/// Row 1134 (`docs/ASSISTANTS.md`): an assistant's thread is made as a Room is; the rest keeps the
/// records on those Rooms.
pub(crate) async fn assistants(
    session_runtime: &SessionRuntime,
    runtime_state: KernelRuntimeState,
    command: KernelCommand,
    request: crate::local::AssistantsRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    use crate::local::{AssistantsRequest as Request, AssistantsResult as Result_};
    let owner = runtime_state.check_assistant_caller(&command)?;
    let result = match request {
        Request::List => Result_::Listed {
            assistants: runtime_state.list_assistants(&owner),
            default_cleared_at_ms: runtime_state.assistant_default_cleared_at_ms(&owner)?,
        },
        Request::Create {
            name,
            choices,
            make_default,
            after_ms,
        } => {
            let _default = crate::runtime::state::DEFAULT_ASSISTANT.lock().await;
            let assistant = create_assistant(
                session_runtime,
                &runtime_state,
                &command,
                owner.clone(),
                name,
                choices,
            )
            .await?;
            if make_default {
                runtime_state
                    .set_default_assistant(&owner, &assistant, after_ms)
                    .await?;
            }
            let assistant = assistant_by_id(&runtime_state, &owner, &assistant)?;
            runtime_state.spawn_assistant_provider_prewarm(
                &assistant.thread.session_id,
                &assistant.thread.agent_id,
            );
            Result_::Created { assistant }
        }
        Request::EnsureDefault { choices, after_ms } => {
            let _default = crate::runtime::state::DEFAULT_ASSISTANT.lock().await;
            match runtime_state
                .default_or_first_assistant(&owner, after_ms)
                .await?
            {
                Some(assistant) => {
                    runtime_state.spawn_assistant_provider_prewarm(
                        &assistant.thread.session_id,
                        &assistant.thread.agent_id,
                    );
                    Result_::Ensured {
                        assistant,
                        created: false,
                    }
                }
                None => {
                    let assistant = create_assistant(
                        session_runtime,
                        &runtime_state,
                        &command,
                        owner.clone(),
                        None,
                        choices,
                    )
                    .await?;
                    runtime_state
                        .set_default_assistant(&owner, &assistant, after_ms)
                        .await?;
                    let assistant = assistant_by_id(&runtime_state, &owner, &assistant)?;
                    runtime_state.spawn_assistant_provider_prewarm(
                        &assistant.thread.session_id,
                        &assistant.thread.agent_id,
                    );
                    Result_::Ensured {
                        assistant,
                        created: true,
                    }
                }
            }
        }
        Request::SetDefault {
            assistant_id,
            after_ms,
        } => {
            let _default = crate::runtime::state::DEFAULT_ASSISTANT.lock().await;
            runtime_state
                .set_default_assistant(&owner, &assistant_id, after_ms)
                .await?
        }
        Request::ClearDefault {
            assistant_id,
            after_ms,
            sync_cleared_at_ms,
        } => {
            let _default = crate::runtime::state::DEFAULT_ASSISTANT.lock().await;
            runtime_state
                .clear_default_assistant(
                    &owner,
                    assistant_id.as_deref(),
                    after_ms,
                    sync_cleared_at_ms,
                )
                .await?
        }
        Request::Rename { assistant_id, name } => {
            let result = runtime_state.rename_assistant(&assistant_id, &name).await?;
            if let Result_::Updated { assistant } = &result {
                name_thread_agent(session_runtime, &command, assistant).await?;
            }
            result
        }
        Request::Delete { assistant_id } => {
            let _default = crate::runtime::state::DEFAULT_ASSISTANT.lock().await;
            let deleting_default = runtime_state
                .default_assistant(&owner)
                .is_some_and(|row| row.assistant_id == assistant_id);
            let session_id = match runtime_state.assistant_room(&assistant_id) {
                Ok(room) => room.id().to_owned(),
                Err(error) => runtime_state
                    .owned
                    .durable_state_store
                    .deleted_assistant_session_id(&assistant_id)?
                    .ok_or(error)?,
            };
            session_runtime
                .dispatch_session_command(
                    command,
                    LocalDaemonRequest::DeleteSession(crate::local::DeleteSessionRequest {
                        session_ref: session_id,
                        workspace_id: None,
                    }),
                )
                .await?;
            if deleting_default {
                runtime_state.mark_replacement_default(&owner).await?;
            }
            runtime_state.remove_assistant_folder(&assistant_id)?;
            Result_::Deleted { assistant_id }
        }
    };
    Ok(LocalDaemonResponse::Assistants { result })
}

/// Makes the hidden Room of a new assistant's thread; answers its id.
async fn create_assistant(
    session_runtime: &SessionRuntime,
    runtime_state: &KernelRuntimeState,
    command: &KernelCommand,
    owner: String,
    name: Option<String>,
    choices: crate::local::AssistantChoices,
) -> Result<String, DaemonError> {
    let request = runtime_state.assistant_session_request(owner.clone(), name, choices)?;
    let assistant_id = request
        .assistant
        .as_ref()
        .expect("an assistant's Room names it")
        .assistant_id
        .clone();
    create_session(
        session_runtime,
        runtime_state.clone(),
        command.clone(),
        request,
    )
    .await?;
    name_thread_agent(
        session_runtime,
        command,
        &assistant_by_id(runtime_state, &owner, &assistant_id)?,
    )
    .await?;
    Ok(assistant_id)
}

/// The thread's agent goes by the assistant's name, so whatever names an agent (the on-screen
/// pointer, "<name> is using your screen", cards) names the assistant.
async fn name_thread_agent(
    session_runtime: &SessionRuntime,
    command: &KernelCommand,
    assistant: &crate::local::AssistantView,
) -> Result<(), DaemonError> {
    session_runtime
        .dispatch_session_command(
            command.clone(),
            LocalDaemonRequest::AliasAgent(crate::local::AliasAgentRequest {
                session_id: assistant.thread.session_id.clone(),
                agent_id: assistant.thread.agent_id.clone(),
                alias: assistant.name.clone(),
            }),
        )
        .await?;
    Ok(())
}

fn assistant_by_id(
    runtime_state: &KernelRuntimeState,
    person: &str,
    assistant_id: &str,
) -> Result<crate::local::AssistantView, DaemonError> {
    let room = runtime_state.assistant_room(assistant_id)?;
    let mut view = runtime_state.assistant_view(&room).ok_or_else(|| {
        crate::room_exec::error("assistant_refused", "the new assistant has no thread")
    })?;
    if !runtime_state.acts_for_room_owner(&room, person) {
        view.is_default = false;
        view.default_since_ms = None;
    }
    Ok(view)
}
