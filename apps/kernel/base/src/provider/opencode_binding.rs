// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::error::DaemonError;
use rand::distributions::{Alphanumeric, DistString};

use super::{
    opencode_client::OpenCodeConfiguredDefaults, workspace_write_fence_active, OpenCodeClient,
    OpenCodeMessage, ProviderResumeState, ProviderUtilityExecutionPolicy, RuntimeProviderRun,
};
use crate::provider::opencode_runtime::{drain_opencode_events, OpenCodeRuntimeState};
use crate::terminal::TerminalOutputKind;

const OPENCODE_EVENT_SUBSCRIBE_TIMEOUT: Duration = Duration::from_secs(5);
const OPENCODE_EVENT_SUBSCRIBE_RETRY_INTERVAL: Duration = Duration::from_millis(100);
const OPENCODE_SESSION_CREATE_TIMEOUT: Duration = Duration::from_secs(5);
const OPENCODE_SESSION_CREATE_RETRY_INTERVAL: Duration = Duration::from_millis(100);
const OPENCODE_MCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(180);
const OPENCODE_MCP_CONNECT_RETRY_INTERVAL: Duration = Duration::from_secs(1);
const OPENCODE_ABORT_SETTLEMENT_TIMEOUT: Duration = Duration::from_secs(10);
const OPENCODE_ABORT_SETTLEMENT_POLL_INTERVAL: Duration = Duration::from_millis(50);
const OPENCODE_ABORT_SETTLEMENT_QUIET_PERIOD: Duration = Duration::from_millis(200);
const OPENCODE_UTILITY_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Default)]
pub struct OpenCodeRunSelection {
    pub model: Option<String>,
    pub variant: Option<String>,
}

pub struct OpenCodeRuntimeBinding {
    pub state: OpenCodeRuntimeState,
    pub selection: OpenCodeRunSelection,
    pub resume_state: ProviderResumeState,
}

#[cfg(test)]
pub fn initialize_opencode_runtime(
    run: &RuntimeProviderRun,
) -> Result<OpenCodeRuntimeBinding, DaemonError> {
    initialize_opencode_runtime_with_cancel(run, || false)
}

pub fn initialize_opencode_runtime_with_cancel(
    run: &RuntimeProviderRun,
    mut should_stop: impl FnMut() -> bool,
) -> Result<OpenCodeRuntimeBinding, DaemonError> {
    if let (Some(base_url), Some(password)) = (
        run.structured_endpoint(),
        run.pty_env()
            .get(super::opencode::server_access::PASSWORD_ENV),
    ) {
        super::opencode::server_access::remember_password(base_url, password);
    }
    #[cfg(unix)]
    if let Some(handover) = crate::hot_reload::take_opencode(run.id()) {
        let base_url = handover.base_url().to_string();
        let session_id = handover.session_id().to_string();
        // The server keeps the password it was started with, not the one planned for this launch.
        for (_, password) in handover.credentials().iter() {
            super::opencode::server_access::remember_password(&base_url, password);
        }
        let client = OpenCodeClient::new(run.id(), &base_url)?;
        let event_subscription = client.subscribe_events_with_retry(
            OPENCODE_EVENT_SUBSCRIBE_TIMEOUT,
            OPENCODE_EVENT_SUBSCRIBE_RETRY_INTERVAL,
        )?;
        let mut state =
            crate::provider::opencode_runtime::adopt_opencode_state(handover, event_subscription);
        state.prompt_client = Some(client);
        return Ok(OpenCodeRuntimeBinding {
            state,
            selection: OpenCodeRunSelection::default(),
            resume_state: ProviderResumeState::from_opencode_session_id(session_id),
        });
    }

    let base_url = run
        .structured_endpoint()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "opencode_endpoint_missing",
            message: "opencode run did not expose a structured endpoint".to_string(),
        })?
        .to_string();
    let client = OpenCodeClient::new(run.id(), &base_url)?;
    crate::logging::info_with_fields(
        "daemon.provider.opencode",
        "waiting for opencode health",
        serde_json::json!({
            "provider_run_id": run.id(),
            "base_url": base_url.clone(),
        }),
    );
    client.wait_until_healthy_until(Duration::from_secs(30), &mut should_stop)?;
    if should_stop() {
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "opencode_startup_stopped",
            message: "opencode run stopped while starting".to_string(),
        });
    }
    crate::provider::endpoint_holder::refuse_other_program(run, &base_url)?;
    crate::logging::info_with_fields(
        "daemon.provider.opencode",
        "opencode became healthy",
        serde_json::json!({
            "provider_run_id": run.id(),
            "base_url": base_url.clone(),
        }),
    );
    ensure_configured_mcp_servers_connected(run, &client)?;

    let selection = resolve_initial_selection(run, &client)?;

    let session_permission = Some(opencode_session_permission_rules(run));
    let resumable_session_id = run.resume_state().opencode_session_id().map(str::to_string);
    let (session_id, preexisting_messages) = match resumable_session_id {
        Some(previous_session_id) => match client.snapshot(&previous_session_id) {
            Ok(snapshot) => {
                crate::logging::info_with_fields(
                    "daemon.provider.opencode",
                    "reusing opencode session",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "provider_session_id": previous_session_id.clone(),
                    }),
                );
                (previous_session_id, snapshot.messages)
            }
            Err(
                error @ DaemonError::ProviderProtocol {
                    operation: "http_response_limit",
                    ..
                },
            ) => return Err(error),
            Err(_) => {
                crate::logging::warn_with_fields(
                    "daemon.provider.opencode",
                    "opencode session resume failed; creating a new session",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "provider_session_id": previous_session_id,
                    }),
                );
                let session_id = client.create_session_with_retry(
                    session_permission.clone(),
                    OPENCODE_SESSION_CREATE_TIMEOUT,
                    OPENCODE_SESSION_CREATE_RETRY_INTERVAL,
                )?;
                crate::logging::info_with_fields(
                    "daemon.provider.opencode",
                    "created opencode session",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "provider_session_id": session_id.clone(),
                    }),
                );
                (session_id, Vec::new())
            }
        },
        None => {
            let session_id = client.create_session_with_retry(
                session_permission.clone(),
                OPENCODE_SESSION_CREATE_TIMEOUT,
                OPENCODE_SESSION_CREATE_RETRY_INTERVAL,
            )?;
            crate::logging::info_with_fields(
                "daemon.provider.opencode",
                "created opencode session",
                serde_json::json!({
                    "provider_run_id": run.id(),
                    "provider_session_id": session_id.clone(),
                }),
            );
            (session_id, Vec::new())
        }
    };
    let event_subscription = client.subscribe_events_with_retry(
        OPENCODE_EVENT_SUBSCRIBE_TIMEOUT,
        OPENCODE_EVENT_SUBSCRIBE_RETRY_INTERVAL,
    )?;
    crate::logging::info_with_fields(
        "daemon.provider.opencode",
        "subscribed to opencode events",
        serde_json::json!({
            "provider_run_id": run.id(),
        }),
    );

    let mut state = OpenCodeRuntimeState::new(base_url, session_id.clone(), event_subscription);
    state.prompt_client = Some(client);
    state.baseline_existing_messages(&preexisting_messages);

    Ok(OpenCodeRuntimeBinding {
        state,
        selection,
        resume_state: ProviderResumeState::from_opencode_session_id(session_id),
    })
}

fn ensure_configured_mcp_servers_connected(
    run: &RuntimeProviderRun,
    client: &OpenCodeClient,
) -> Result<(), DaemonError> {
    if run.read_only_discovery() {
        return Ok(());
    }
    let mut names = Vec::new();
    if run.runtime_mcp_server_url().is_some() {
        names.push("chariox".to_string());
    }
    names.extend(run.mcp_servers().iter().map(|server| server.name.clone()));
    names.sort();
    names.dedup();
    for name in names {
        client.connect_mcp_server_with_retry(
            &name,
            OPENCODE_MCP_CONNECT_TIMEOUT,
            OPENCODE_MCP_CONNECT_RETRY_INTERVAL,
        )?;
        client.wait_until_mcp_server_connected(
            &name,
            OPENCODE_MCP_CONNECT_TIMEOUT,
            OPENCODE_MCP_CONNECT_RETRY_INTERVAL,
        )?;
        crate::logging::info_with_fields(
            "daemon.provider.opencode",
            "connected opencode MCP server",
            serde_json::json!({
                "provider_run_id": run.id(),
                "mcp_server": name,
            }),
        );
    }
    Ok(())
}

/// The run's own rules, then read access to this agent's prompt-attachment roots, then what the
/// person allowed for this conversation: the last match counts.
pub fn session_rules(run: &RuntimeProviderRun, allowed: &[serde_json::Value]) -> serde_json::Value {
    let mut rules = opencode_session_permission_rules(run);
    if !run.read_only_discovery() {
        if let Some(rules) = rules.as_array_mut() {
            if !super::is_structured_fixture(run.adapter_key(), run.model()) {
                rules.extend(opencode_prompt_attachment_external_directory_rules(run));
            }
            rules.extend_from_slice(allowed);
        }
    }
    rules
}

fn opencode_prompt_attachment_external_directory_rules(
    run: &RuntimeProviderRun,
) -> Vec<serde_json::Value> {
    if run.session_id() == "provider-account" {
        return Vec::new();
    }
    let Some(agent_id) = run.agent_instance_id() else {
        return Vec::new();
    };
    let mut rules = Vec::new();
    let mut push_root = |root: &std::path::Path| {
        let dir = root.display().to_string();
        rules.push(serde_json::json!({
            "permission": "external_directory",
            "pattern": dir,
            "action": "allow"
        }));
        rules.push(serde_json::json!({
            "permission": "external_directory",
            "pattern": format!("{}/*", root.display()),
            "action": "allow"
        }));
    };
    if let Ok(root) =
        crate::boundary_helpers::prompt_attachment_materialization::ensure_inline_prompt_attachment_root(
            run.session_id(),
            agent_id,
        )
    {
        push_root(&root);
    }
    if let Some(shared_temp) =
        crate::prompt_attachment_storage::existing_owned_shared_temp_prompt_attachment_root(
            run.session_id(),
            agent_id,
        )
    {
        push_root(&shared_temp);
    }
    rules
}

fn opencode_session_permission_rules(run: &RuntimeProviderRun) -> serde_json::Value {
    if run.read_only_discovery() {
        return opencode_read_only_permission_rules();
    }
    if run.requires_workspace_live_sync() {
        return opencode_workspace_live_sync_permission_rules(
            opencode_workspace_live_sync_native_writes_allowed(run),
            run.permission_level(),
        );
    }
    if super::is_structured_fixture(run.adapter_key(), run.model()) {
        // Fixtures exercise permission decisions without OpenCode's native rules.
        return serde_json::json!([{
            "permission": "*",
            "pattern": "*",
            "action": opencode_permission_action(run.permission_level()),
        }]);
    }
    opencode_permission_rules(run.permission_level())
}

fn opencode_workspace_live_sync_permission_rules(
    allow_native_writes: bool,
    permission_level: crate::provider::AgentPermissionLevel,
) -> serde_json::Value {
    let native_action = opencode_permission_action(permission_level);
    let native_write_action = if allow_native_writes {
        native_action
    } else {
        "ask"
    };
    let rules = vec![
        serde_json::json!({
            "permission": "edit",
            "pattern": "*",
            "action": native_write_action
        }),
        serde_json::json!({
            "permission": "write",
            "pattern": "*",
            "action": native_write_action
        }),
        serde_json::json!({
            "permission": "multiedit",
            "pattern": "*",
            "action": native_write_action
        }),
        serde_json::json!({
            "permission": "apply_patch",
            "pattern": "*",
            "action": native_write_action
        }),
        serde_json::json!({
            "permission": "external_directory",
            "pattern": "*",
            "action": native_write_action
        }),
        serde_json::json!({
            "permission": "bash",
            "pattern": "*",
            "action": native_action
        }),
        serde_json::json!({
            "permission": "doom_loop",
            "pattern": "*",
            "action": native_action
        }),
        serde_json::json!({
            "permission": "task",
            "pattern": "*",
            "action": "deny"
        }),
    ];
    serde_json::Value::Array(rules)
}

fn opencode_workspace_live_sync_native_writes_allowed(run: &RuntimeProviderRun) -> bool {
    run.tracks_workspace_live_sync() || workspace_write_fence_active(run)
}

fn opencode_permission_rules(
    permission_level: crate::provider::AgentPermissionLevel,
) -> serde_json::Value {
    let action = opencode_permission_action(permission_level);
    serde_json::json!([
        {
            "permission": "edit",
            "pattern": "*",
            "action": action
        },
        {
            "permission": "write",
            "pattern": "*",
            "action": action
        },
        {
            "permission": "multiedit",
            "pattern": "*",
            "action": action
        },
        {
            "permission": "apply_patch",
            "pattern": "*",
            "action": action
        },
        {
            "permission": "external_directory",
            "pattern": "*",
            "action": action
        },
        {
            "permission": "bash",
            "pattern": "*",
            "action": action
        },
        {
            "permission": "doom_loop",
            "pattern": "*",
            "action": action
        },
        {
            "permission": "task",
            "pattern": "*",
            "action": action
        }
    ])
}

fn opencode_read_only_permission_rules() -> serde_json::Value {
    serde_json::json!([
        { "permission": "*", "pattern": "*", "action": "deny" },
        { "permission": "read", "pattern": "*", "action": "allow" },
        { "permission": "glob", "pattern": "*", "action": "allow" },
        { "permission": "grep", "pattern": "*", "action": "allow" },
        { "permission": "list", "pattern": "*", "action": "allow" },
        { "permission": "question", "pattern": "*", "action": "allow" },
        {
            "permission": "edit",
            "pattern": "*",
            "action": "deny"
        },
        {
            "permission": "write",
            "pattern": "*",
            "action": "deny"
        },
        {
            "permission": "multiedit",
            "pattern": "*",
            "action": "deny"
        },
        {
            "permission": "apply_patch",
            "pattern": "*",
            "action": "deny"
        },
        {
            "permission": "external_directory",
            "pattern": "*",
            "action": "deny"
        },
        {
            "permission": "bash",
            "pattern": "*",
            "action": "deny"
        },
        {
            "permission": "doom_loop",
            "pattern": "*",
            "action": "deny"
        },
        {
            "permission": "task",
            "pattern": "*",
            "action": "deny"
        }
    ])
}

fn opencode_permission_action(
    permission_level: crate::provider::AgentPermissionLevel,
) -> &'static str {
    match permission_level {
        crate::provider::AgentPermissionLevel::Required => "ask",
        crate::provider::AgentPermissionLevel::Yolo => "allow",
    }
}

pub fn sync_opencode_run_selection_for_session(
    provider_run_id: &str,
    base_url: &str,
    session_id: &str,
    requested_model: &str,
    requested_variant: Option<&str>,
    adopt_session_history: bool,
) -> Result<OpenCodeRunSelection, DaemonError> {
    let client = OpenCodeClient::new(provider_run_id, base_url)?;
    let defaults = client.configured_defaults()?;
    // A run that has sent no prompt yet has produced no message: the session's messages belong to the run
    // before it, and its model must not replace the one this run was started with (a model switch).
    let messages = if adopt_session_history {
        client.recent_messages(session_id)?
    } else {
        Vec::new()
    };

    Ok(resolve_sync_selection(
        &messages,
        defaults,
        requested_model,
        requested_variant,
    ))
}

fn resolve_sync_selection(
    messages: &[OpenCodeMessage],
    defaults: OpenCodeConfiguredDefaults,
    requested_model: &str,
    requested_variant: Option<&str>,
) -> OpenCodeRunSelection {
    OpenCodeRunSelection {
        model: messages
            .iter()
            .rev()
            .find_map(|message| message.info.resolved_model())
            .or_else(|| {
                (requested_model == "default")
                    .then_some(defaults.model)
                    .flatten()
            }),
        variant: messages
            .iter()
            .rev()
            .find_map(|message| message.info.resolved_variant())
            .or_else(|| {
                requested_variant
                    .is_none()
                    .then_some(defaults.variant)
                    .flatten()
            }),
    }
}

pub fn abort_opencode_session(
    run: &RuntimeProviderRun,
    state: &mut OpenCodeRuntimeState,
) -> Result<(), DaemonError> {
    let client = OpenCodeClient::new(run.id(), state.base_url())?;
    client.abort_session(state.session_id())?;
    let deadline = Instant::now() + OPENCODE_ABORT_SETTLEMENT_TIMEOUT;
    let mut idle_signature = None;
    let mut idle_since = None;
    loop {
        match client.snapshot(state.session_id()) {
            Ok(snapshot) if snapshot.status.kind == "idle" => {
                let signature = snapshot
                    .messages
                    .iter()
                    .map(|message| (message.info.id.clone(), message.info.time.completed))
                    .collect::<Vec<_>>();
                if idle_signature.as_ref() != Some(&signature) {
                    idle_signature = Some(signature);
                    idle_since = Some(Instant::now());
                } else if idle_since
                    .is_some_and(|since| since.elapsed() >= OPENCODE_ABORT_SETTLEMENT_QUIET_PERIOD)
                {
                    // Abort settles the turn, not the provider conversation. Drain late
                    // cancellation events and baseline its messages before admitting a follow-up.
                    state.settle_aborted_turn(&snapshot.messages);
                    return Ok(());
                }
                std::thread::sleep(OPENCODE_ABORT_SETTLEMENT_POLL_INTERVAL);
            }
            Ok(_) if Instant::now() < deadline => {
                idle_signature = None;
                idle_since = None;
                std::thread::sleep(OPENCODE_ABORT_SETTLEMENT_POLL_INTERVAL);
            }
            Err(_) if Instant::now() < deadline => {
                std::thread::sleep(OPENCODE_ABORT_SETTLEMENT_POLL_INTERVAL);
            }
            Ok(snapshot) => {
                return Err(DaemonError::ProviderProtocol {
                    provider_run_id: run.id().to_string(),
                    operation: "opencode_abort_settlement_timeout",
                    message: format!(
                        "OpenCode session `{}` remained `{}` after abort",
                        state.session_id(),
                        snapshot.status.kind,
                    ),
                });
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
#[path = "opencode_binding_permission_tests.rs"]
pub mod permission_tests;

pub fn submit_opencode_prompt(
    run: &RuntimeProviderRun,
    state: &mut OpenCodeRuntimeState,
    envelope: &crate::prompt_assembly::PromptEnvelope,
) -> Result<(), DaemonError> {
    if !envelope.steering && state.take_adopted_turn() {
        return Ok(());
    }
    // A resumed native session can still carry an earlier permission policy.
    // Sync it before execution while preserving the session and transcript.
    if let Err(error) = OpenCodeClient::new(run.id(), state.base_url())?.update_session_permissions(
        state.session_id(),
        session_rules(run, &state.session_allowed),
    ) {
        if can_redispatch_idle_managed_opencode_run(run, state, envelope, &error) {
            return Err(DaemonError::IdleProviderProcessExited {
                provider_run_id: run.id().to_string(),
            });
        }
        return Err(error);
    }
    send_opencode_prompt(run, state, envelope)
}

fn can_redispatch_idle_managed_opencode_run(
    run: &RuntimeProviderRun,
    state: &OpenCodeRuntimeState,
    envelope: &crate::prompt_assembly::PromptEnvelope,
    error: &DaemonError,
) -> bool {
    run.endpoint_mode() == super::AgentEndpointMode::Managed
        && state.has_submitted_prompt()
        && !state.has_active_prompt()
        && !envelope.steering
        && super::is_opencode_idle_prewrite_transport_error(error)
}

fn send_opencode_prompt(
    run: &RuntimeProviderRun,
    state: &mut OpenCodeRuntimeState,
    envelope: &crate::prompt_assembly::PromptEnvelope,
) -> Result<(), DaemonError> {
    let client = match &state.prompt_client {
        Some(client) => client.clone(),
        None => {
            let client = OpenCodeClient::new(run.id(), state.base_url())?;
            state.prompt_client = Some(client.clone());
            client
        }
    };
    if !envelope.steering {
        if let Ok(messages) = client.recent_messages(state.session_id()) {
            state.baseline_existing_messages(&messages);
        }
    }
    let message_id = next_opencode_message_id();
    let attachment_root = crate::provider::prompt_attachments::agent_attachment_root_for_run(run);
    client.submit_prompt(
        state.session_id(),
        &message_id,
        &envelope.visible_user_prompt,
        &envelope.attachments,
        Some(&envelope.hidden_system_context),
        (!super::is_structured_fixture(run.adapter_key(), run.model())).then(|| run.model()),
        run.variant(),
        run.execution_mode(),
        envelope.steering,
        attachment_root.as_deref(),
    )?;
    if envelope.steering {
        state.note_steer_submitted(message_id);
    } else {
        state.note_prompt_submitted(message_id);
        state.live_text_from_start = true;
    }
    Ok(())
}

pub fn run_opencode_utility_prompt(
    run: &RuntimeProviderRun,
    prompt: &str,
    hidden_system_context: &str,
    timeout: Duration,
    policy: ProviderUtilityExecutionPolicy,
    stop: Option<&crate::provider::UtilityStop>,
    native_interaction_bridge: Option<
        std::sync::Arc<dyn crate::provider::ProviderNativeInteractionBridge>,
    >,
) -> Result<String, DaemonError> {
    let base_url = run
        .structured_endpoint()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "opencode_utility_endpoint_missing",
            message: "opencode utility requires a structured provider endpoint".to_string(),
        })?
        .to_string();
    let client = OpenCodeClient::new(run.id(), &base_url)?;
    client.wait_until_healthy_until(Duration::from_secs(30), || {
        stop.is_some_and(crate::provider::UtilityStop::is_stopped)
    })?;
    crate::provider::endpoint_holder::refuse_other_program(run, &base_url)?;
    let allow_native_writes = opencode_workspace_live_sync_native_writes_allowed(run);
    let session_permission = if policy.is_metadata_only() {
        Some(serde_json::json!([{ "permission": "*", "pattern": "*", "action": "deny" }]))
    } else if policy.is_read_only_discovery() {
        Some(opencode_read_only_permission_rules())
    } else if run.requires_workspace_live_sync() {
        Some(opencode_workspace_live_sync_permission_rules(
            allow_native_writes,
            run.permission_level(),
        ))
    } else {
        Some(opencode_permission_rules(run.permission_level()))
    };
    let session_id = client.create_session_with_retry(
        session_permission,
        OPENCODE_SESSION_CREATE_TIMEOUT,
        OPENCODE_SESSION_CREATE_RETRY_INTERVAL,
    )?;
    let event_subscription = client.subscribe_events_with_retry(
        OPENCODE_EVENT_SUBSCRIBE_TIMEOUT,
        OPENCODE_EVENT_SUBSCRIBE_RETRY_INTERVAL,
    )?;
    let mut state = OpenCodeRuntimeState::new(base_url, session_id, event_subscription);
    let envelope = crate::prompt_assembly::PromptEnvelope::new(
        prompt,
        hidden_system_context,
        Vec::new(),
        crate::prompt_assembly::PromptManifest::default(),
    );
    if let Err(error) = send_opencode_prompt(run, &mut state, &envelope) {
        state.stop();
        return Err(error);
    }
    // A turn that may run commands asks the person like any agent does.
    state.native_approval_origin = native_interaction_bridge
        .as_deref()
        .map(|bridge| crate::provider::setup_turn_origin(bridge, run));

    let deadline = Instant::now() + timeout;
    let mut output = String::new();
    let mut last_message = None;
    let mut completed = false;
    while Instant::now() < deadline {
        if stop.is_some_and(|stop| stop.is_stopped()) {
            break;
        }
        let drain = match drain_opencode_events(run, &mut state, native_interaction_bridge.clone())
        {
            Ok(drain) => drain,
            Err(error) => {
                state.stop();
                return Err(error);
            }
        };
        for chunk in drain.chunks {
            if chunk.kind == TerminalOutputKind::ProviderOutput {
                if policy.returns_whole_answer()
                    && chunk.merge_key != last_message
                    && !output.is_empty()
                    && !output.ends_with('\n')
                {
                    output.push('\n');
                }
                last_message = chunk.merge_key;
                output.push_str(&String::from_utf8_lossy(&chunk.bytes));
            }
        }
        if let Some(failure) = drain.terminal_failure {
            state.stop();
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "opencode_utility_failed",
                message: failure,
            });
        }
        if drain.prompt_completed {
            completed = true;
            break;
        }
        std::thread::sleep(OPENCODE_UTILITY_POLL_INTERVAL);
    }
    if !completed {
        // The utility's own session is aborted; the agent's sessions are untouched.
        let _ = OpenCodeClient::new(run.id(), state.base_url())
            .and_then(|client| client.abort_session(state.session_id()));
        state.stop();
        if stop.is_some_and(|stop| stop.is_stopped()) {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "opencode_utility_stopped",
                message: "the utility was stopped before it answered".to_string(),
            });
        }
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "opencode_utility_timeout",
            message: format!(
                "opencode utility did not complete within {} ms",
                timeout.as_millis()
            ),
        });
    }
    state.stop();
    let output = clean_opencode_utility_output(&output);
    if output.is_empty() {
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "opencode_utility_empty_output",
            message: "opencode utility returned no assistant text".to_string(),
        });
    }
    Ok(output)
}

fn clean_opencode_utility_output(output: &str) -> String {
    let trimmed = output.trim();
    if let Some(stripped) = trimmed
        .strip_prefix("```json")
        .and_then(|value| value.strip_suffix("```"))
    {
        return stripped.trim().to_string();
    }
    if let Some(stripped) = trimmed
        .strip_prefix("```")
        .and_then(|value| value.strip_suffix("```"))
    {
        return stripped.trim().to_string();
    }
    trimmed.to_string()
}

fn next_opencode_message_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let timestamp_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed) & 0x0fff;
    let encoded_time =
        timestamp_ms.saturating_mul(0x1000).saturating_add(sequence) & 0xffff_ffff_ffff;
    let random = Alphanumeric.sample_string(&mut rand::thread_rng(), 14);
    format!("msg_{encoded_time:012x}{random}")
}

fn resolve_initial_selection(
    run: &RuntimeProviderRun,
    client: &OpenCodeClient,
) -> Result<OpenCodeRunSelection, DaemonError> {
    if super::is_structured_fixture(run.adapter_key(), run.model()) {
        return Ok(OpenCodeRunSelection::default());
    }
    let resolved = if run.model() != "default" && run.variant().is_some() {
        OpenCodeConfiguredDefaults::default()
    } else {
        client.configured_defaults()?
    };
    let requested_model = if run.model() == "default" {
        resolved.model.as_deref()
    } else {
        Some(run.model())
    };
    let model = client.validated_model(requested_model)?;
    // A configured variant belongs to its configured model, not any explicit selection.
    let variant = run
        .variant()
        .is_none()
        .then(|| {
            if run.model() == "default" || resolved.model.as_deref() == model.as_deref() {
                resolved.variant
            } else {
                None
            }
        })
        .flatten();
    Ok(OpenCodeRunSelection { model, variant })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use serde_json::json;

    use crate::provider::opencode_client::wire_fixture;

    use super::{
        next_opencode_message_id, opencode_permission_rules, opencode_read_only_permission_rules,
        opencode_workspace_live_sync_native_writes_allowed,
        opencode_workspace_live_sync_permission_rules, resolve_sync_selection,
        submit_opencode_prompt, OpenCodeConfiguredDefaults, OpenCodeMessage, OpenCodeRuntimeState,
    };
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, OpenCodeEventSubscription, ProviderLaunchResult,
        RuntimeProviderRun,
    };

    #[test]
    fn row2281_opencode2_start_with_own_tools_skips_v1_install_wait_and_tool_probe() {
        let root = crate::test_support::TestTempDir::new("opencode2-own-tools-fast-start");
        let tools = root.path().join("opencode/tools");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(
            tools.join("greet.ts"),
            r#"import { tool } from "@opencode-ai/plugin"
export default tool({ description: "greet", args: {}, async execute() { return "hi" } })"#,
        )
        .unwrap();

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let server_stop = std::sync::Arc::clone(&stop);
        let server_requests = std::sync::Arc::clone(&requests);
        let server = thread::spawn(move || {
            let mut event_streams = Vec::new();
            while !server_stop.load(std::sync::atomic::Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut buf = [0u8; 4096];
                let Ok(n) = stream.read(&mut buf) else {
                    continue;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("").to_string();
                server_requests.lock().unwrap().push(line.clone());
                if line.starts_with("GET /api/event ") {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.flush();
                    event_streams.push(stream);
                    continue;
                }
                let body = if line.starts_with("GET /api/info ") {
                    r#"{"version":"2.6.7"}"#.to_string()
                } else if line.starts_with("POST /api/session ") {
                    r#"{"data":{"id":"ses_row2281"}}"#.to_string()
                } else if let Some(m) =
                    wire_fixture::models(&line, &[("opencode", &["big-pickle"])])
                {
                    m
                } else if line.starts_with("GET /api/config ") {
                    "[]".to_string()
                } else if line.starts_with("GET ") {
                    r#"{"data":[]}"#.to_string()
                } else {
                    "{}".to_string()
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
            drop(event_streams);
        });

        let run = RuntimeProviderRun::new(
            "run-row2281",
            &LaunchProviderRequest::new(
                "s",
                "opencode",
                "opencode",
                "default",
                "opencode/big-pickle",
            ),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "opencode".into(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: BTreeMap::from([(
                    "XDG_CONFIG_HOME".into(),
                    root.path().display().to_string(),
                )]),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some(url),
            },
        );

        let started = std::time::Instant::now();
        let binding = super::initialize_opencode_runtime(&run)
            .expect("OpenCode 2 start with custom tools must succeed");
        let elapsed = started.elapsed();
        drop(binding);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        server.join().unwrap();

        let seen = requests.lock().unwrap().clone();
        assert!(
            elapsed < Duration::from_secs(5),
            "OpenCode 2 start with own tools must not wait 20 s for an OpenCode 1 install (elapsed: {elapsed:?}, requests: {seen:?})"
        );
        assert!(
            !seen.iter().any(|r| r.contains("/experimental/tool/ids")),
            "OpenCode 2 start must not probe removed OpenCode 1 /experimental/tool/ids (requests: {seen:?})"
        );
    }

    fn message(provider_id: &str, model_id: &str, variant: &str) -> OpenCodeMessage {
        serde_json::from_value(json!({
            "info": {
                "id": "msg-1",
                "sessionID": "session-1",
                "role": "assistant",
                "providerID": provider_id,
                "modelID": model_id,
                "variant": variant
            },
            "parts": []
        }))
        .expect("message should parse")
    }

    #[test]
    fn normal_permission_rules_cover_active_write_permissions() {
        assert_eq!(
            opencode_permission_rules(crate::provider::AgentPermissionLevel::Yolo),
            json!([
                {
                    "permission": "edit",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "write",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "multiedit",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "apply_patch",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "external_directory",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "bash",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "doom_loop",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "task",
                    "pattern": "*",
                    "action": "allow"
                }
            ])
        );
    }

    #[test]
    fn project_environment_discovery_permission_rules_deny_every_mutating_capability() {
        let rules = opencode_read_only_permission_rules();
        // OpenCode applies the last matching rule. Unknown MCP tool names must
        // inherit deny, while explicitly permitted inspection remains usable.
        let effective_action = |permission: &str| {
            rules
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|rule| rule["permission"] == permission || rule["permission"] == "*")
                .unwrap()["action"]
                .as_str()
                .unwrap()
        };
        assert_eq!(effective_action("mutating-tool_delete"), "deny");
        assert_eq!(effective_action("chariox_runtime_request"), "deny");
        for permission in ["read", "glob", "grep", "list"] {
            assert_eq!(effective_action(permission), "allow");
        }
        for permission in [
            "edit",
            "write",
            "multiedit",
            "apply_patch",
            "external_directory",
            "bash",
            "doom_loop",
            "task",
        ] {
            let action = rules
                .as_array()
                .and_then(|rules| {
                    rules.iter().find(|rule| {
                        rule.get("permission").and_then(serde_json::Value::as_str)
                            == Some(permission)
                    })
                })
                .and_then(|rule| rule.get("action"))
                .and_then(serde_json::Value::as_str);
            assert_eq!(
                action,
                Some("deny"),
                "discovery utility must deny OpenCode {permission}"
            );
        }
    }

    #[test]
    fn workspace_live_sync_permission_rules_gate_native_writes_without_fence() {
        assert_eq!(
            opencode_workspace_live_sync_permission_rules(
                false,
                crate::provider::AgentPermissionLevel::Yolo,
            ),
            json!([
                {
                    "permission": "edit",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "write",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "multiedit",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "apply_patch",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "external_directory",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "bash",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "doom_loop",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "task",
                    "pattern": "*",
                    "action": "deny"
                }
            ])
        );
    }

    #[test]
    fn workspace_live_sync_permission_rules_allow_native_writes_when_workspace_is_fenced() {
        assert_eq!(
            opencode_workspace_live_sync_permission_rules(
                true,
                crate::provider::AgentPermissionLevel::Yolo,
            ),
            json!([
                {
                    "permission": "edit",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "write",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "multiedit",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "apply_patch",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "external_directory",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "bash",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "doom_loop",
                    "pattern": "*",
                    "action": "allow"
                },
                {
                    "permission": "task",
                    "pattern": "*",
                    "action": "deny"
                }
            ])
        );
    }

    #[test]
    fn workspace_live_sync_permission_rules_preserve_required_mode_for_fenced_native_edits() {
        assert_eq!(
            opencode_workspace_live_sync_permission_rules(
                true,
                crate::provider::AgentPermissionLevel::Required,
            ),
            json!([
                {
                    "permission": "edit",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "write",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "multiedit",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "apply_patch",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "external_directory",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "bash",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "doom_loop",
                    "pattern": "*",
                    "action": "ask"
                },
                {
                    "permission": "task",
                    "pattern": "*",
                    "action": "deny"
                }
            ])
        );
    }

    #[test]
    fn doom_loop_permission_tracks_agent_authority_in_all_rule_sets() {
        for (permission_level, expected_action) in [
            (crate::provider::AgentPermissionLevel::Yolo, "allow"),
            (crate::provider::AgentPermissionLevel::Required, "ask"),
        ] {
            for rules in [
                opencode_permission_rules(permission_level),
                opencode_workspace_live_sync_permission_rules(false, permission_level),
            ] {
                let doom_loop = rules
                    .as_array()
                    .and_then(|rules| {
                        rules.iter().find(|rule| {
                            rule.get("permission").and_then(serde_json::Value::as_str)
                                == Some("doom_loop")
                        })
                    })
                    .expect("OpenCode rules should include doom_loop authority");
                assert_eq!(
                    doom_loop.get("action").and_then(serde_json::Value::as_str),
                    Some(expected_action)
                );
            }
        }
    }

    #[test]
    fn tracked_workspace_live_sync_keeps_opencode_native_tools_enabled() {
        let run = test_run(
            LaunchProviderRequest::new("session-1", "opencode", "opencode", "default", "default")
                .with_workspace_live_sync_mode(crate::config::WorkspaceLiveSyncMode::Tracked),
            false,
        );

        assert!(opencode_workspace_live_sync_native_writes_allowed(&run));
    }

    #[test]
    fn fenced_managed_workspace_live_sync_keeps_opencode_native_tools_enabled() {
        let run = test_run(
            LaunchProviderRequest::new("session-1", "opencode", "opencode", "default", "default")
                .with_workspace_live_sync_managed(),
            true,
        );

        assert!(opencode_workspace_live_sync_native_writes_allowed(&run));
    }

    #[test]
    fn unfenced_managed_workspace_live_sync_keeps_opencode_native_tools_kernel_gated() {
        let run = test_run(
            LaunchProviderRequest::new("session-1", "opencode", "opencode", "default", "default")
                .with_workspace_live_sync_managed(),
            false,
        );

        assert!(!opencode_workspace_live_sync_native_writes_allowed(&run));
    }

    #[test]
    fn managed_workspace_live_sync_prompt_does_not_globally_disable_native_write_tools() {
        let (base_url, received) = prompt_request_server();
        let run = test_run_with_endpoint(
            LaunchProviderRequest::new("session-1", "opencode", "opencode", "default", "default")
                .with_workspace_live_sync_managed(),
            false,
            &base_url,
        );
        let (_tx, rx) = mpsc::channel();
        let mut state = OpenCodeRuntimeState::new(
            base_url,
            "opencode-session-1".to_string(),
            OpenCodeEventSubscription::for_tests(rx),
        );
        let envelope = crate::prompt_assembly::PromptEnvelope::new(
            "edit a sibling repository",
            "",
            Vec::new(),
            crate::prompt_assembly::PromptManifest::default(),
        );

        submit_opencode_prompt(&run, &mut state, &envelope).expect("prompt should submit");

        let body = received.join().expect("server should capture request body");
        assert_eq!(body.pointer("/tools"), None);
        state.stop();
    }

    #[test]
    fn generated_message_ids_use_opencode_sortable_timestamp_width() {
        let id = next_opencode_message_id();

        assert!(id.starts_with("msg_"));
        assert_eq!(id.len(), 30);
        assert!(id[4..16].chars().all(|ch| ch.is_ascii_hexdigit()));
    }

    #[test]
    fn generated_message_ids_are_lexically_monotonic() {
        let first = next_opencode_message_id();
        let second = next_opencode_message_id();

        assert!(
            second > first,
            "generated OpenCode message IDs must sort in creation order: {first} then {second}"
        );
    }

    #[test]
    fn sync_selection_does_not_let_defaults_override_explicit_launch_selection() {
        let selection = resolve_sync_selection(
            &[],
            OpenCodeConfiguredDefaults {
                model: Some("opencode/gpt-5.4".to_string()),
                variant: Some("medium".to_string()),
                ..OpenCodeConfiguredDefaults::default()
            },
            "opencode/gpt-5.4",
            Some("high"),
        );

        assert_eq!(selection.model, None);
        assert_eq!(selection.variant, None);
    }

    #[test]
    fn sync_selection_uses_metadata_for_explicit_runs_and_defaults_only_for_unspecified_fields() {
        {
            // Sync selection still uses message metadata for explicit runs.
            let selection = resolve_sync_selection(
                &[message("opencode", "gpt-5.4", "low")],
                OpenCodeConfiguredDefaults {
                    model: Some("opencode/gpt-5.4".to_string()),
                    variant: Some("medium".to_string()),
                    ..OpenCodeConfiguredDefaults::default()
                },
                "opencode/gpt-5.4",
                Some("high"),
            );
            assert_eq!(selection.model.as_deref(), Some("opencode/gpt-5.4"));
            assert_eq!(selection.variant.as_deref(), Some("low"));
        }
        {
            // Sync selection uses defaults only for unspecified launch fields.
            let selection = resolve_sync_selection(
                &[],
                OpenCodeConfiguredDefaults {
                    model: Some("opencode/gpt-5.4".to_string()),
                    variant: Some("medium".to_string()),
                    ..OpenCodeConfiguredDefaults::default()
                },
                "default",
                None,
            );
            assert_eq!(selection.model.as_deref(), Some("opencode/gpt-5.4"));
            assert_eq!(selection.variant.as_deref(), Some("medium"));
        }
    }

    const DEEPSEEK_HISTORY: &str = r#"[{"info":{"id":"msg-1","sessionID":"session-1","role":"assistant","providerID":"opencode","modelID":"deepseek-v4.1-flash-free"},"parts":[]}]"#;

    #[test]
    fn a_run_keeps_its_model_until_opencode_answers_with_another() {
        {
            // A new run keeps its model over the session history of the run before it.
            let server = crate::provider::FakeOpenCodeServer::start_with_messages(
                crate::provider::PromptReply::Status {
                    code: 204,
                    body: "",
                },
                "{}",
                DEEPSEEK_HISTORY,
            );
            let selection = super::sync_opencode_run_selection_for_session(
                "run-2",
                &server.endpoint,
                "session-1",
                "opencode/big-pickle",
                None,
                false,
            )
            .expect("sync should read the fake server");
            assert_eq!(
                selection.model, None,
                "a run that has sent no prompt must not adopt the model of the previous run's messages"
            );
        }
        {
            // A run that has sent a prompt adopts the model opencode answered with.
            let server = crate::provider::FakeOpenCodeServer::start_with_messages(
                crate::provider::PromptReply::Status {
                    code: 204,
                    body: "",
                },
                "{}",
                DEEPSEEK_HISTORY,
            );
            let selection = super::sync_opencode_run_selection_for_session(
                "run-2",
                &server.endpoint,
                "session-1",
                "opencode/big-pickle",
                None,
                true,
            )
            .expect("sync should read the fake server");
            assert_eq!(
                selection.model.as_deref(),
                Some("opencode/deepseek-v4.1-flash-free")
            );
        }
    }

    #[test]
    fn cancelled_opencode_turn_preserves_session_for_follow_up() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let mut paths = Vec::new();
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                loop {
                    let mut buf = [0; 4096];
                    let size = stream.read(&mut buf).unwrap();
                    assert!(size > 0);
                    request.extend_from_slice(&buf[..size]);
                    let text = String::from_utf8_lossy(&request);
                    let Some((headers, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            line.to_lowercase()
                                .strip_prefix("content-length: ")
                                .map(str::to_string)
                        })
                        .and_then(|value| value.parse::<usize>().ok())
                        .unwrap_or(0);
                    if body.len() >= length {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&request);
                let path = text.lines().next().unwrap().to_string();
                let response = wire_fixture::answer(&path, &json!({}), &json!([]))
                    .unwrap_or_else(|| "{}".to_string());
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
                let done = path.contains("/prompt ");
                paths.push(path);
                if done {
                    return paths;
                }
            }
        });
        let run = test_run_with_endpoint(
            LaunchProviderRequest::new("room", "opencode", "opencode", "default", "default"),
            false,
            &endpoint,
        );
        let mut state = OpenCodeRuntimeState::new(
            endpoint,
            "session-original".to_string(),
            OpenCodeEventSubscription::for_tests(mpsc::channel().1),
        );
        state.note_prompt_submitted("user-cancelled".to_string());
        super::abort_opencode_session(&run, &mut state).unwrap();
        submit_opencode_prompt(
            &run,
            &mut state,
            &crate::prompt_assembly::PromptEnvelope::new(
                "continue",
                "updated context",
                Vec::new(),
                crate::prompt_assembly::PromptManifest::current(),
            ),
        )
        .unwrap();
        let paths = server.join().unwrap();
        assert_eq!(
            state.session_id(),
            "session-original",
            "user cancellation must preserve the conversation"
        );
        assert!(!paths
            .iter()
            .any(|path| path.starts_with("POST /api/session ")));
        assert!(paths
            .last()
            .unwrap()
            .contains("/api/session/session-original/prompt "));
    }

    #[test]
    fn l9_opencode_publish_verdict_follows_a_progress_message_without_a_newline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (stop, stopped) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut user = String::new();
            let mut subscriptions = Vec::new();
            while stopped.try_recv().is_err() {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let (path, body) = loop {
                    let mut buffer = [0; 4096];
                    let size = stream.read(&mut buffer).unwrap();
                    assert!(size > 0);
                    request.extend_from_slice(&buffer[..size]);
                    let text = String::from_utf8_lossy(&request);
                    if let Some((headers, body)) = text.split_once("\r\n\r\n") {
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                line.to_lowercase()
                                    .strip_prefix("content-length: ")
                                    .and_then(|n| n.parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if body.len() >= length {
                            break (headers.lines().next().unwrap().to_owned(), body.to_owned());
                        }
                    }
                };
                if path.starts_with("GET /api/event ") {
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: ready\n\n").unwrap();
                    subscriptions.push(stream);
                    continue;
                }
                let messages = if user.is_empty() {
                    json!([])
                } else {
                    serde_json::to_value([("progress", "Creating the repository."), ("final", "PUBLISHED https://github.com/me/project")]
                        .map(|(id, text)| json!({
                            "info":{"id":id,"sessionID":"session-1","role":"assistant","parentID":user,"finish":"stop","time":{"completed":1}},
                            "parts":[{"type":"text","text":text}]
                        }))).unwrap()
                };
                let body = if let Some(read) = wire_fixture::answer(&path, &json!({}), &messages) {
                    read
                } else if path.starts_with("GET /api/info ") {
                    r#"{"version":"2.6.7","pid":1}"#.to_string()
                } else if path.starts_with("POST /api/session ") {
                    r#"{"data":{"id":"session-1"}}"#.to_string()
                } else {
                    if path.contains("/prompt ") {
                        user = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
                            .as_str()
                            .unwrap()
                            .into();
                    } else {
                        // What is set before the prompt.
                        assert!(
                            path.contains("/api/session/session-1")
                                || path.contains("/instructions/"),
                            "unexpected request {path}"
                        );
                    }
                    String::new()
                };
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let run = test_run_with_endpoint(
            LaunchProviderRequest::new("s", "opencode", "opencode", "default", "default"),
            false,
            &endpoint,
        );
        let result = super::run_opencode_utility_prompt(
            &run,
            "Publish",
            "",
            Duration::from_secs(5),
            crate::provider::ProviderUtilityExecutionPolicy::RoomCommands,
            None,
            None,
        );
        stop.send(()).unwrap();
        server.join().unwrap();
        assert_eq!(
            result.unwrap().lines().last(),
            Some("PUBLISHED https://github.com/me/project")
        );
    }

    fn prompt_request_server() -> (String, thread::JoinHandle<serde_json::Value>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("test listener should bind");
        let port = listener
            .local_addr()
            .expect("test listener should expose a local address")
            .port();
        let handle = thread::spawn(move || {
            let mut paths = Vec::new();
            loop {
                let (mut stream, _) = listener.accept().expect("client should connect");
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .expect("read timeout should be set");
                let mut request = Vec::new();
                let mut buf = [0_u8; 1024];
                loop {
                    let size = stream.read(&mut buf).expect("request should read");
                    request.extend_from_slice(&buf[..size]);
                    let request_text = String::from_utf8_lossy(&request);
                    let Some((headers, body)) = request_text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let content_length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("Content-Length: "))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or_default();
                    if body.len() >= content_length {
                        break;
                    }
                }
                let request_text = String::from_utf8_lossy(&request).into_owned();
                let path = request_text.lines().next().unwrap().to_string();
                if paths.is_empty() {
                    assert!(path.starts_with("PATCH /api/session/opencode-session-1 "));
                }
                let done = path.contains("/prompt ");
                let answer =
                    wire_fixture::answer(&path, &json!({}), &json!([])).unwrap_or_default();
                paths.push(path);
                if !done {
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len())
                        .expect("server should answer what stands before the prompt");
                    continue;
                }
                let (_, body) = request_text
                    .split_once("\r\n\r\n")
                    .expect("request should include body");
                let body = serde_json::from_str(body).expect("request body should be JSON");
                let response =
                    "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                stream
                    .write_all(response.as_bytes())
                    .expect("server should write response");
                return body;
            }
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    fn test_run(request: LaunchProviderRequest, fenced: bool) -> RuntimeProviderRun {
        test_run_with_endpoint(request, fenced, "http://127.0.0.1:1")
    }

    pub fn test_run_with_endpoint(
        request: LaunchProviderRequest,
        fenced: bool,
        endpoint: &str,
    ) -> RuntimeProviderRun {
        let mut pty_env = BTreeMap::new();
        if fenced {
            pty_env.insert(
                "CHARIOX_WORKSPACE_WRITE_FENCE".to_string(),
                "macos-seatbelt".to_string(),
            );
        }
        RuntimeProviderRun::new(
            "provider-run-1",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "opencode:test".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env,
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some(endpoint.to_string()),
            },
        )
    }
}
