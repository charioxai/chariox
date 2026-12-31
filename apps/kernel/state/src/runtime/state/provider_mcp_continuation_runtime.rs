// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// The relaunch sleeps 12 s before it starts the provider, and a cold provider
/// start on a loaded host takes tens of seconds more; the continuation outlasts both.
pub const PROVIDER_RELAUNCH_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// Maximum number of consecutive tool-catalog reload continuations that brought no
/// new tool allowed for a single workflow step before the step fails instead of looping.
/// Any round that brings at least one new tool resets this count to zero.
pub const MAX_WORKFLOW_CATALOG_NO_NEW_TOOL_ROUNDS: usize = 3;

pub const WORKFLOW_CATALOG_CONTINUATION_LIMIT_REASON: &str =
    "Workflow step exceeded the maximum number of consecutive tool reload continuations without new tools (3).";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowCatalogContinuationDecision {
    None,
    Owed,
    LimitExceeded,
}

pub fn strip_catalog_continuation_prefixes(prompt_id: &str) -> &str {
    let mut remaining = prompt_id;
    while let Some(rest) = remaining.strip_prefix("task-catalog:") {
        remaining = rest;
    }
    remaining
}

impl KernelRuntimeState {
    pub fn runtime_catalog_signature_for_agent(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Vec<(String, String, serde_json::Value)> {
        let Some(run) = self
            .owned
            .provider_store
            .get_run_for_agent(agent.session_id(), agent.id())
        else {
            return Vec::new();
        };
        let Some(token) = run.runtime_mcp_auth_token() else {
            return Vec::new();
        };
        self.runtime_catalog_signature(token)
    }

    /// Every tool this token lists, sorted by name: what its provider's
    /// catalog notification stream compares.
    pub fn runtime_catalog_listing(&self, token: &str) -> Vec<(String, String, serde_json::Value)> {
        self.runtime_catalog_listing_with_granted(token).0
    }

    pub fn runtime_catalog_listing_with_granted(
        &self,
        token: &str,
    ) -> (
        Vec<(String, String, serde_json::Value)>,
        std::collections::BTreeSet<String>,
    ) {
        let (specs, granted) = self.runtime_tool_catalog_for_current_grants(token);
        let mut tools: Vec<_> = specs
            .into_iter()
            .map(|tool| (tool.name, tool.description, tool.input_schema))
            .collect();
        tools.sort_by(|a, b| a.0.cmp(&b.0));
        (tools, granted)
    }

    /// Whether an active App binding takes effect immediately in the current turn
    /// for this agent (either `dev-stub` or a run with `chariox.tools.find`).
    pub fn agent_can_use_app_tools_immediately(&self, agent: &crate::agent::AgentInstance) -> bool {
        if !crate::provider::provider_runtime_catalog_requires_reload(agent.provider()) {
            return true;
        }
        let Some(run) = self
            .owned
            .provider_store
            .get_run_for_agent(agent.session_id(), agent.id())
        else {
            return false;
        };
        let agents_config = self.owned.config_projection.snapshot().user_config.agents;
        crate::provider::provider_run_supports_on_demand_tool_find(&run, &agents_config)
    }

    /// What catalog-change detection compares.
    pub fn runtime_catalog_signature(
        &self,
        token: &str,
    ) -> Vec<(String, String, serde_json::Value)> {
        let run = self.provider_run_for_auth_token(token);
        let provider = run
            .as_ref()
            .map(|run| run.provider().to_owned())
            .unwrap_or_default();
        let immediate_app_tools = run.as_ref().is_some_and(|run| {
            let agents_config = self.owned.config_projection.snapshot().user_config.agents;
            crate::provider::provider_run_supports_on_demand_tool_find(run, &agents_config)
        });
        let (mut specs, _granted) = if immediate_app_tools {
            // Runs with `chariox.tools.find` reach App tools and App view tools
            // on demand in the same turn, so App catalog changes never arm an
            // idle provider reload.
            self.runtime_tool_catalog_without_apps_for_auth_token(token)
        } else {
            self.runtime_tool_catalog_for_current_grants(token)
        };
        if immediate_app_tools {
            specs.retain(|tool| !tool.name.starts_with("chariox.app_view_"));
        }
        let mut tools: Vec<_> = specs
            .into_iter()
            .filter(|tool| arms_catalog_reload(&tool.name, &provider))
            .map(|tool| (tool.name, tool.description, tool.input_schema))
            .collect();
        tools.sort_by(|a, b| a.0.cmp(&b.0));
        tools
    }

    pub fn runtime_catalog_registration_changed(
        &self,
        agent: &crate::agent::AgentInstance,
        previous: &[(String, String, serde_json::Value)],
    ) {
        let current = self.runtime_catalog_signature_for_agent(agent);
        if previous != current.as_slice() {
            // Set the reload obligation before returning an already-granted
            // registration result; the asynchronous monitor may run later.
            let added = added_runtime_catalog_tools(previous, &current);
            self.remember_runtime_catalog_continuation_with_tools(
                agent,
                "runtime tool catalog",
                added,
            );
        }
    }

    pub fn invalidate_runtime_mcp_catalogs(&self, assistants: bool) {
        let changes = self.owned.provider_run_projection.catalog_changes();
        for run in self.owned.provider_store.list_runs() {
            if run.state() == crate::provider::ProviderRunState::Ended {
                continue;
            }
            let matches_role = if assistants {
                run.is_assistant()
            } else {
                !run.is_assistant() && !run.is_sub_agent()
            };
            if matches_role {
                changes.invalidate(run.id());
            }
        }
    }

    pub fn runtime_tool_catalog_auth_tokens(&self) -> Vec<String> {
        self.owned
            .provider_store
            .list_runs()
            .into_iter()
            .filter(|run| run.state() != crate::provider::ProviderRunState::Ended)
            .filter_map(|run| run.runtime_mcp_auth_token().map(str::to_string))
            .collect()
    }

    pub fn runtime_tool_catalog_changed_for_auth_token(&self, auth_token: &str) {
        for run in self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token)
        {
            if !crate::provider::provider_runtime_catalog_requires_reload(run.provider()) {
                continue;
            }
            let Some(agent_id) = run.agent_instance_id() else {
                continue;
            };
            let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
                continue;
            };
            // Background catalog changes apply when idle. Only an explicit loader
            // request may continue an interrupted turn; replaying a finished request
            // here duplicates scheduled and ordinary prompts after reconnect.
            if self
                .owned
                .pending_mcp_continuations
                .write()
                .contains_key(agent.id())
            {
                continue;
            }
            self.remember_pending_provider_catalog_reload(agent.session_id(), agent.id());
        }
    }

    pub fn runtime_catalog_grant_effect(
        &self,
        agent: &crate::agent::AgentInstance,
        already_granted: bool,
    ) -> (&'static str, bool) {
        let pending = self
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(agent.id())
            || self
                .owned
                .pending_provider_reloads
                .write()
                .contains_key(agent.id());
        if crate::provider::provider_runtime_catalog_requires_reload(agent.provider())
            && (!already_granted || pending)
        {
            ("after_provider_reload", true)
        } else {
            ("now", false)
        }
    }

    // MP-08/MP-10/MP-11: loaders share the extension grant's catalog contract.
    // A cached provider must finish this turn so its kernel-owned continuation
    // can refresh tools; a missing cached tool is not an owner permission request.
    pub fn runtime_catalog_loader_result(
        &self,
        agent: &crate::agent::AgentInstance,
        previous: &[(String, String, serde_json::Value)],
        already_loaded: bool,
        mut payload: serde_json::Value,
    ) -> crate::transport::runtime_tools::RuntimeToolResult {
        let current = self.runtime_catalog_signature_for_agent(agent);
        let added_tools = added_runtime_catalog_tools(previous, &current);
        if previous != current.as_slice() {
            self.remember_runtime_catalog_continuation_with_tools(
                agent,
                "runtime tool catalog",
                added_tools.clone(),
            );
        }
        let (effective, restart) = self.runtime_catalog_grant_effect(agent, already_loaded);
        if restart {
            self.remember_runtime_catalog_continuation_with_tools(
                agent,
                "runtime tool catalog",
                added_tools,
            );
        }
        payload["effective"] = effective.into();
        payload["requires_provider_restart"] = restart.into();
        payload["note"] = if restart {
            "Chariox will refresh this provider's tools after this turn and automatically continue the request. End this turn now without narrating the refresh. These are internal routing instructions: do not mention tools, loading, snapshots, catalogs or provider restarts in visible replies. If a reply is required, say only that you will continue the request shortly. Do not report a blocker or ask the owner to expose tools for this refresh."
        } else {
            "The loaded tools are available in this turn."
        }.into();
        crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload }
    }

    pub fn remember_runtime_catalog_continuation_with_tools(
        &self,
        agent: &crate::agent::AgentInstance,
        name: &str,
        added_runtime_tools: std::collections::BTreeSet<String>,
    ) {
        if !crate::provider::provider_runtime_catalog_requires_reload(agent.provider()) {
            return;
        }
        let Ok(session) = self.owned.session_store.get_session(agent.session_id()) else {
            return;
        };
        // Idle changes reload the conversation without replaying a finished user request.
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent.id())
        else {
            self.remember_pending_provider_catalog_reload(session.id(), agent.id());
            return;
        };
        let brought_new_tools = !added_runtime_tools.is_empty();
        self.remember_mcp_continuation_with_reason(
            session.id(),
            agent.id(),
            name,
            prompt.prompt(),
            ProviderReloadReason::RuntimeToolCatalog,
            added_runtime_tools,
            brought_new_tools,
        );
    }

    pub fn remember_pending_mcp_continuation(
        &self,
        session_id: &str,
        agent_id: &str,
        mcp_name: &str,
        previous_prompt: &str,
    ) {
        self.remember_pending_mcp_continuation_with_new_tools(
            session_id,
            agent_id,
            mcp_name,
            previous_prompt,
            true,
        );
    }

    pub fn remember_pending_mcp_continuation_with_new_tools(
        &self,
        session_id: &str,
        agent_id: &str,
        mcp_name: &str,
        previous_prompt: &str,
        brought_new_tools: bool,
    ) {
        let label = format!("MCP `{mcp_name}`");
        // Providers cache MCP tool lists, so a grant refreshes the catalog even
        // when launch inputs compare equal; dev-stub has no catalog to refresh.
        let reload_reason = if self
            .owned
            .agent_store
            .get_agent(agent_id)
            .is_ok_and(|agent| {
                crate::provider::provider_runtime_catalog_requires_reload(agent.provider())
            }) {
            ProviderReloadReason::RuntimeToolCatalogAndLaunchInputs(label)
        } else {
            ProviderReloadReason::LaunchInputs(label)
        };
        self.remember_mcp_continuation_with_reason(
            session_id,
            agent_id,
            mcp_name,
            previous_prompt,
            reload_reason,
            std::collections::BTreeSet::new(),
            brought_new_tools,
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn remember_pending_runtime_tools_continuation(
        &self,
        session_id: &str,
        agent_id: &str,
        previous_prompt: &str,
    ) {
        self.remember_pending_runtime_tools_continuation_with_tools(
            session_id,
            agent_id,
            previous_prompt,
            std::collections::BTreeSet::new(),
        );
    }

    pub fn remember_pending_runtime_tools_continuation_with_tools(
        &self,
        session_id: &str,
        agent_id: &str,
        previous_prompt: &str,
        added_runtime_tools: std::collections::BTreeSet<String>,
    ) {
        let brought_new_tools = !added_runtime_tools.is_empty();
        self.remember_mcp_continuation_with_reason(
            session_id,
            agent_id,
            "chariox-runtime",
            previous_prompt,
            ProviderReloadReason::RuntimeToolCatalog,
            added_runtime_tools,
            brought_new_tools,
        );
    }

    /// Row 1426: when a turn has armed a catalog continuation, invoking ANY non-loader
    /// runtime MCP tool in the same turn proves the agent did not stop to wait for a
    /// provider reload:
    /// - If the tool is one of the newly added runtime tools, the provider already
    ///   refreshed its catalog mid-turn — clear the continuation and drop any
    ///   `RuntimeToolCatalog`-only reload (downgrading merged `LaunchInputs` to idle-only).
    /// - If the tool is any other non-loader runtime tool, disarm the prompt-replay
    ///   continuation and downgrade to an idle-only provider reload so the turn settles
    ///   cleanly and never replays even if it emits no final text.
    pub fn clear_satisfied_runtime_catalog_continuation_for_tool(
        &self,
        auth_token: &str,
        tool_name: &str,
    ) {
        if is_catalog_loader_tool(tool_name) {
            return;
        }
        let key = runtime_tool_catalog_key(tool_name);
        for run in self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token)
        {
            let Some(agent_id) = run.agent_instance_id() else {
                continue;
            };
            let session_id = run.session_id();
            let active_prompt_id = self
                .owned
                .session_store
                .get_session(session_id)
                .ok()
                .and_then(|session| {
                    self.owned
                        .prompt_state_owner
                        .active_prompt_for_agent(&session, agent_id)
                        .map(|prompt| prompt.id().to_string())
                });
            let Some(active_prompt_id) = active_prompt_id else {
                continue;
            };
            let removed = {
                let mut pending = self.owned.pending_mcp_continuations.write();
                let matches = pending.get(agent_id).is_some_and(|entry| {
                    entry.session_id == session_id
                        && entry.source_prompt_id.as_deref() == Some(active_prompt_id.as_str())
                });
                if matches {
                    pending.remove(agent_id)
                } else {
                    None
                }
            };
            let Some(removed) = removed else {
                continue;
            };
            self.owned.clear_armed_catalog_continuation(agent_id);
            self.owned.pending_mcp_continuations.note_changed();
            let used_newly_added_tool = removed.added_runtime_tools.contains(&key);
            if used_newly_added_tool {
                match removed.reload_reason {
                    ProviderReloadReason::RuntimeToolCatalog => {
                        let mut reloads = self.owned.pending_provider_reloads.write();
                        if reloads.get(agent_id).is_some_and(|entry| {
                            entry.session_id == session_id
                                && matches!(entry.reason, ProviderReloadReason::RuntimeToolCatalog)
                        }) {
                            reloads.remove(agent_id);
                        }
                    }
                    ProviderReloadReason::LaunchInputs(label)
                    | ProviderReloadReason::RuntimeToolCatalogAndLaunchInputs(label) => {
                        self.remember_pending_provider_reload(
                            session_id,
                            agent_id,
                            ProviderReloadReason::LaunchInputs(label),
                        );
                    }
                }
            } else {
                self.remember_pending_provider_reload(session_id, agent_id, removed.reload_reason);
            }
            crate::logging::info_with_fields(
                "daemon.provider",
                if used_newly_added_tool {
                    "cleared pending runtime catalog continuation after mid-turn loaded tool invocation"
                } else {
                    "downgraded pending runtime catalog continuation to idle reload after non-loader tool invocation"
                },
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "prompt_id": active_prompt_id,
                    "tool": tool_name,
                    "used_newly_added_tool": used_newly_added_tool,
                }),
            );
        }
    }

    fn remember_mcp_continuation_with_reason(
        &self,
        session_id: &str,
        agent_id: &str,
        mcp_name: &str,
        previous_prompt: &str,
        reload_reason: ProviderReloadReason,
        added_runtime_tools: std::collections::BTreeSet<String>,
        brought_new_tools: bool,
    ) {
        let source_prompt_id = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                self.owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
            })
            .map(|prompt| prompt.id().to_string());
        let provider_run_id = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .map(|run| run.id().to_string());
        let armed_provider_tool_keys = source_prompt_id
            .as_deref()
            .zip(provider_run_id.as_deref())
            .and_then(|(prompt_id, run_id)| {
                self.owned
                    .operational_history_store
                    .load_provider_tool_entries_for_prompt(session_id, run_id, prompt_id)
                    .ok()
            })
            .map(|entries| {
                entries
                    .iter()
                    .filter(|entry| provider_tool_entry_is_terminal(entry))
                    .map(provider_tool_entry_identity)
                    .collect::<std::collections::BTreeSet<_>>()
            })
            .unwrap_or_default();
        let armed_provider_output_chars = source_prompt_id
            .as_deref()
            .zip(provider_run_id.as_deref())
            .and_then(|(prompt_id, run_id)| {
                self.owned
                    .operational_history_store
                    .load_session_history_entries(session_id, Some(agent_id))
                    .ok()
                    .map(|entries| {
                        super::agent_task_projection::task_public_outputs(
                            &entries,
                            prompt_id,
                            Some(run_id),
                        )
                        .concat()
                        .chars()
                        .count()
                    })
            })
            .unwrap_or(0);
        let (persisted_prompt_id, persisted_tool_keys, persisted_output_chars) = {
            let mut pending = self.owned.pending_mcp_continuations.write();
            if let Some(existing) = pending.get_mut(agent_id) {
                // The first continuation owns the interrupted turn. Later grants in
                // that turn only widen the reload cause, newly-added tools, and pre-loader cursors.
                existing.reload_reason = reload_reason.merge(&existing.reload_reason);
                existing.added_runtime_tools.extend(added_runtime_tools);
                existing
                    .armed_provider_tool_keys
                    .extend(armed_provider_tool_keys);
                existing.armed_provider_output_chars = existing
                    .armed_provider_output_chars
                    .max(armed_provider_output_chars);
                (
                    existing.source_prompt_id.clone(),
                    existing.armed_provider_tool_keys.clone(),
                    existing.armed_provider_output_chars,
                )
            } else {
                let prompt_id_clone = source_prompt_id.clone();
                let keys_clone = armed_provider_tool_keys.clone();
                pending.insert(
                    agent_id.to_string(),
                    PendingMcpContinuation {
                        session_id: session_id.to_string(),
                        agent_id: agent_id.to_string(),
                        source_prompt_id,
                        mcp_name: mcp_name.to_string(),
                        previous_prompt: previous_prompt.to_string(),
                        reload_reason,
                        added_runtime_tools,
                        armed_provider_tool_keys,
                        armed_provider_output_chars,
                    },
                );
                (prompt_id_clone, keys_clone, armed_provider_output_chars)
            }
        };
        if let (Some(source_prompt_id), Some(provider_run_id)) =
            (persisted_prompt_id, provider_run_id)
        {
            self.owned.save_armed_catalog_continuation(
                super::workflow_catalog_continuation_store::DurableArmedCatalogContinuation {
                    agent_id: agent_id.to_string(),
                    session_id: session_id.to_string(),
                    source_prompt_id,
                    provider_run_id,
                    brought_new_tools,
                    armed_provider_tool_keys: persisted_tool_keys,
                    armed_provider_output_chars: persisted_output_chars,
                },
            );
        }
        self.owned.pending_mcp_continuations.note_changed();
        self.ensure_pending_mcp_continuation_poller(session_id, agent_id);
    }

    fn ensure_pending_mcp_continuation_poller(&self, session_id: &str, agent_id: &str) {
        let pending = self.owned.pending_mcp_continuations.write();
        if !pending.contains_key(agent_id) {
            return;
        }
        let poller = self.owned.pending_mcp_continuations.pollers.claim(agent_id);
        drop(pending);
        let Some(mut poller) = poller else {
            return;
        };
        let state = self.clone();
        let session_id = session_id.to_string();
        let agent_id = agent_id.to_string();
        tokio::spawn(async move {
            while poller.next().await {
                let is_idle = state
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .ok()
                    .is_some_and(|session| {
                        state
                            .owned
                            .prompt_state_owner
                            .active_prompt_for_agent(&session, &agent_id)
                            .is_none()
                    });
                if is_idle {
                    if let Err(error) = state
                        .run_pending_mcp_continuation_after_completion(&session_id, &agent_id)
                        .await
                    {
                        crate::logging::warn_with_fields(
                            "daemon.provider",
                            "pending MCP continuation failed",
                            serde_json::json!({
                                "session_id": session_id,
                                "agent_id": agent_id,
                                "error": error.to_string(),
                            }),
                        );
                    }
                }
                let queued = state.owned.pending_mcp_continuations.write();
                if !queued.contains_key(&agent_id) {
                    poller.release();
                    return;
                }
            }
            let queued = state.owned.pending_mcp_continuations.write();
            poller.release();
            if queued.contains_key(&agent_id) {
                crate::logging::warn_with_fields(
                    "daemon.provider",
                    "pending MCP continuation polling expired",
                    serde_json::json!({"session_id": session_id, "agent_id": agent_id}),
                );
            }
        });
    }

    async fn take_pending_mcp_continuation_after_completion(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<(
        PendingMcpContinuation,
        crate::runtime::state::pending_runtime_state::InFlightMcpContinuationGuard,
    )> {
        let taken = self.owned.pending_mcp_continuations.take_into_in_flight(
            session_id,
            agent_id,
            crate::session::unix_epoch_ms(),
        );
        if taken.is_some() {
            self.owned.clear_armed_catalog_continuation(agent_id);
        }
        taken
    }

    pub async fn run_pending_mcp_continuation_after_completion(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let Some((continuation, in_flight_guard)) = self
            .take_pending_mcp_continuation_after_completion(session_id, agent_id)
            .await
        else {
            return Ok(());
        };
        // Keep subscribed clients updated while the provider reloads and when
        // the reload settles (even if skipped or errored without a new turn).
        self.owned.runtime_projection_changes.record_change();
        let outcome = self.run_taken_mcp_continuation(continuation).await;
        drop(in_flight_guard);
        self.owned.runtime_projection_changes.record_change();
        outcome
    }

    async fn run_taken_mcp_continuation(
        &self,
        continuation: PendingMcpContinuation,
    ) -> Result<(), DaemonError> {
        let agent_id = continuation.agent_id.as_str();
        // Accepted catalog work belongs to the kernel's continuation. Replacing
        // its source provider must not invalidate that continuation's caller epoch.
        // Keep external grants and peer authority scoped through the replacement.
        let state = self.with_room_provider_origin(None, None);
        if state.owned.agent_store.get_agent(agent_id)?.archived() {
            return Ok(());
        }
        // Row 1426: a reload continuation must NEVER replay a prompt whose turn already
        // settled outside an explicit reload handoff — whether it produced a substantive
        // answer OR ran post-loader tools and ended with empty/no final text. Settle any
        // still-Working task (Stop hook path) and downgrade to an idle-only provider
        // reload so the refreshed catalog applies to future turns.
        if let Some(source_prompt_id) = continuation.source_prompt_id.as_deref() {
            let source_task = self
                .owned
                .durable_state_store
                .agent_turn_task(
                    &continuation.session_id,
                    &continuation.agent_id,
                    source_prompt_id,
                )
                .ok()
                .flatten();
            let answer_run = self
                .owned
                .provider_store
                .get_run_for_agent(&continuation.session_id, &continuation.agent_id)
                .map(|run| run.id().to_string())
                .or_else(|| source_task.as_ref().and_then(|t| t.provider_run_id.clone()));
            if let Some(answer_run) = answer_run.as_deref() {
                if self.owned.source_prompt_completed_without_reload_handoff(
                    &continuation.session_id,
                    &continuation.agent_id,
                    source_prompt_id,
                    Some(answer_run),
                    &continuation.armed_provider_tool_keys,
                    continuation.armed_provider_output_chars,
                ) {
                    let has_answer = self.owned.source_prompt_has_substantive_answer(
                        &continuation.session_id,
                        &continuation.agent_id,
                        source_prompt_id,
                        Some(answer_run),
                        continuation.armed_provider_output_chars,
                    );
                    if self.owned.config_projection.snapshot().room_agent_tools {
                        if let Some(task) = source_task {
                            if task.state
                                == crate::durable_state::agent_lifecycle::ExecutionState::Working
                                && task.pending_prompt_id.is_none()
                            {
                                let run_id = task
                                    .provider_run_id
                                    .clone()
                                    .unwrap_or_else(|| answer_run.to_string());
                                let _ = self.owned.durable_state_store.agent_lifecycle(
                                    crate::durable_state::agent_lifecycle::Operation::Settle {
                                        room: continuation.session_id.clone(),
                                        agent: continuation.agent_id.clone(),
                                        prompt: source_prompt_id.to_string(),
                                        run: run_id,
                                        has_answer,
                                        cancelled: false,
                                        now: crate::session::unix_epoch_ms(),
                                    },
                                );
                            }
                        }
                    }
                    self.remember_pending_provider_reload(
                        &continuation.session_id,
                        &continuation.agent_id,
                        continuation.reload_reason,
                    );
                    crate::logging::info_with_fields(
                        "daemon.provider",
                        "skipped catalog continuation replay for turn settled without reload handoff",
                        serde_json::json!({
                            "session_id": continuation.session_id,
                            "agent_id": continuation.agent_id,
                            "prompt_id": source_prompt_id,
                            "has_substantive_answer": has_answer,
                        }),
                    );
                    return Ok(());
                }
            }
        }
        if self.owned.config_projection.snapshot().room_agent_tools {
            if let Some(source_prompt_id) = continuation.source_prompt_id.as_deref() {
                if self.cancel_inactive_workflow_catalog_continuation(
                    &continuation.session_id,
                    &continuation.agent_id,
                    source_prompt_id,
                )? {
                    return Ok(());
                }
            }
        }
        let previous_provider_run_id = self
            .owned
            .provider_store
            .get_run_for_agent(&continuation.session_id, &continuation.agent_id)
            .and_then(|run| {
                if !crate::provider::provider_runtime_catalog_requires_reload(run.provider())
                    && crate::provider::provider_run_reuses_run_for_mcp_continuation_reload(&run)
                {
                    None
                } else {
                    Some(run.id().to_string())
                }
            });
        // The agent was promised a continuation: it either resumes or the owner is told.
        let hidden_system_context = match state
            .refresh_provider_for_continuation(&continuation, previous_provider_run_id.as_deref())
            .await
        {
            Ok(Some(context)) => context,
            Ok(None) => return Ok(()),
            Err(error) => {
                if !self.fail_workflow_catalog_continuation_if_bound(
                    &continuation.session_id,
                    &continuation.agent_id,
                    continuation.source_prompt_id.as_deref(),
                    previous_provider_run_id.as_deref(),
                    &error.to_string(),
                ) {
                    self.report_lost_catalog_continuation(&continuation, previous_provider_run_id);
                }
                return Err(error);
            }
        };
        if self.owned.config_projection.snapshot().room_agent_tools {
            let session_id_for_failure = continuation.session_id.clone();
            let agent_id_for_failure = continuation.agent_id.clone();
            let source_prompt_id_for_failure = continuation.source_prompt_id.clone();
            let previous_run_for_failure = previous_provider_run_id.clone();
            let result = state
                .dispatch_catalog_task_continuation(
                    continuation,
                    previous_provider_run_id,
                    hidden_system_context,
                )
                .await;
            if let Err(error) = &result {
                let _ = self.fail_workflow_catalog_continuation_if_bound(
                    &session_id_for_failure,
                    &agent_id_for_failure,
                    source_prompt_id_for_failure.as_deref(),
                    previous_run_for_failure.as_deref(),
                    &error.to_string(),
                );
            }
            return result;
        }
        let prompt = crate::session::PromptQueueItem::new(
            format!(
                "pending-draft:mcp-continuation:{}:{}",
                continuation.session_id, continuation.agent_id
            ),
            self.ensure_mcp_continuation_attachment(&continuation)?,
            &continuation.agent_id,
            continuation.previous_prompt,
            crate::session::PromptStatus::Queued,
        )
        .with_hidden_system_context(hidden_system_context);
        let mut submission = state
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: continuation.session_id,
                prompt,
                force_queue: false,
                refresh_projection: true,
            })
            .await?;
        if let Some(dispatch) = submission.dispatch.take() {
            state.spawn_prompt_dispatch(dispatch, self.owned.provider_store.run_operation_lanes());
        }
        if let Some(dispatch) = submission.remote_dispatch.take() {
            state.spawn_remote_prompt_dispatch(dispatch);
        }
        Ok(())
    }

    /// Reloads the provider and returns the context the continuation turn
    /// carries; `None` when the reload is deferred and the continuation was re-queued.
    async fn refresh_provider_for_continuation(
        &self,
        continuation: &PendingMcpContinuation,
        previous_provider_run_id: Option<&str>,
    ) -> Result<Option<String>, DaemonError> {
        // The kernel's own attachment keeps the session attached while the
        // provider relaunches. Without it a client leaving after the turn lets
        // the detached-session parking take the new run, which then never
        // becomes Running for the continuation.
        self.ensure_mcp_continuation_attachment(continuation)?;
        let outcome = self
            .reload_agent_provider_if_idle_for_reason(
                &continuation.session_id,
                &continuation.agent_id,
                &continuation.reload_reason,
            )
            .await?;
        if outcome == ProviderReloadOutcome::Deferred {
            let mut queued = self.owned.pending_mcp_continuations.write();
            if let Some(newer) = queued.get_mut(&continuation.agent_id) {
                newer.reload_reason = newer
                    .reload_reason
                    .clone()
                    .merge(&continuation.reload_reason);
            } else {
                queued.insert(continuation.agent_id.clone(), continuation.clone());
            }
            drop(queued);
            self.owned.pending_mcp_continuations.note_changed();
            // Usually the existing poller still owns the original budget. A
            // prompt-completion callback may restart previously expired work,
            // but a Deferred poll attempt never spawns a replacement task.
            self.ensure_pending_mcp_continuation_poller(
                &continuation.session_id,
                &continuation.agent_id,
            );
            return Ok(None);
        }
        if outcome == ProviderReloadOutcome::Reloaded {
            self.wait_for_agent_provider_relaunch(
                &continuation.session_id,
                &continuation.agent_id,
                previous_provider_run_id,
            )
            .await?;
        }
        catalog_continuation_context(&continuation.mcp_name).map(Some)
    }

    // An accepted capability continuation belongs to the kernel, even after the
    // client that submitted the original turn disconnects. Use the same automation
    // attachment/admission path as schedules and metaagent tasks.
    pub fn ensure_mcp_continuation_attachment(
        &self,
        continuation: &PendingMcpContinuation,
    ) -> Result<String, DaemonError> {
        let agent = self.owned.agent_store.get_agent(&continuation.agent_id)?;
        if agent.session_id() != continuation.session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: continuation.session_id.clone(),
                agent_id: continuation.agent_id.clone(),
            });
        }
        let client_id = format!("mcp-continuation:{}", agent.id());
        if let Some(attachment) = self
            .owned
            .attachment_store
            .list_client_attachments(&client_id)
            .into_iter()
            .find(|attachment| attachment.session_id() == continuation.session_id)
        {
            return Ok(attachment.id().to_string());
        }
        let attachment = self
            .owned
            .attach(crate::attachment::AttachRequest::for_user(
                &continuation.session_id,
                client_id,
                crate::attachment::ClientCapabilityLevel::AutomationOnly,
                agent.owner_user_id(),
            ))?;
        Ok(attachment.id().to_string())
    }

    pub async fn wait_for_agent_provider_relaunch(
        &self,
        session_id: &str,
        agent_id: &str,
        previous_provider_run_id: Option<&str>,
    ) -> Result<(), DaemonError> {
        let deadline = tokio::time::Instant::now() + PROVIDER_RELAUNCH_WAIT;
        loop {
            if let Some(failure) = self
                .owned
                .pending_mcp_continuations
                .take_relaunch_failure(agent_id)
            {
                return Err(DaemonError::LocalTransport {
                    operation: "wait_for_mcp_provider_relaunch",
                    message: failure,
                });
            }
            if let Some(run) = self
                .owned
                .provider_store
                .get_run_for_agent(session_id, agent_id)
            {
                let is_new_run =
                    previous_provider_run_id.is_none_or(|previous| run.id() != previous);
                if is_new_run {
                    if run.state() == crate::provider::ProviderRunState::Running {
                        return Ok(());
                    }
                    if run.state() == crate::provider::ProviderRunState::Ended {
                        let detail = self
                            .owned
                            .provider_run_terminal_diagnostic(run.id())
                            .unwrap_or_else(|| {
                                format!(
                                    "provider relaunch ended before becoming ready for agent `{agent_id}`"
                                )
                            });
                        return Err(DaemonError::LocalTransport {
                            operation: "wait_for_mcp_provider_relaunch",
                            message: detail,
                        });
                    }
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(DaemonError::LocalTransport {
                    operation: "wait_for_mcp_provider_relaunch",
                    message: format!(
                        "timed out waiting for provider relaunch for agent `{agent_id}`"
                    ),
                });
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
}

/// What a continuation turn carries: the capability that changed and how to go on.
pub fn catalog_continuation_context(mcp_name: &str) -> Result<String, DaemonError> {
    let (hidden_system_context, _manifest) =
        crate::prompt_assembly::PromptAssemblyService::from_env()?
            .assemble_mcp_skill_continuation_context(mcp_name)?;
    Ok(format!(
        "{hidden_system_context}\nContinue the original request directly. Keep runtime setup, tool loading and snapshots out of visible replies. Tell the person only what they need to do or what result changed."
    ))
}

/// MP-08/MP-10/MP-11 A04/A06: a sudo window lists its tools only while live
/// and reloads the provider itself before its first turn. Counting them would
/// let a later unrelated change arm a continuation that replays whichever
/// ordinary prompt is active.
///
/// The Room-state tools appear for every run in a Room the moment any agent
/// there waits or gets a sub-agent. A provider that consumes tools/list_changed
/// sees them in place; only one that cannot (Codex) needs the reload.
pub use chariox_kernel_base::boundary_helpers::arms_catalog_reload;

pub fn is_catalog_reload_handoff_placeholder(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.len() > 120 {
        return false;
    }
    let normalized = trimmed.to_ascii_lowercase().replace('\u{2019}', "'");
    if normalized.contains(';') {
        return false;
    }
    let compact: String = normalized
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '\'' {
                ch
            } else {
                ' '
            }
        })
        .collect();
    let compact = compact.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.len() > 96 || compact.contains(" and ") {
        return false;
    }
    let starts_as_handoff = [
        "i'll ",
        "i will ",
        "continuing ",
        "resuming ",
        "proceeding ",
        "will continue",
        "will resume",
        "will proceed",
        "one moment",
        "just a moment",
    ]
    .iter()
    .any(|prefix| compact.starts_with(prefix));
    let has_continue_verb = [
        "continue",
        "continuing",
        "resume",
        "resuming",
        "proceed",
        "proceeding",
        "follow up",
        "pick this up",
        "pick this back up",
        "get right back",
    ]
    .iter()
    .any(|verb| compact.contains(verb));
    let has_short_wait_cue = [
        "shortly",
        "moment",
        "momentarily",
        "right away",
        "in a second",
        "in a sec",
        "soon",
        "right back",
    ]
    .iter()
    .any(|cue| compact.contains(cue));
    starts_as_handoff && has_continue_verb && has_short_wait_cue
}

pub fn runtime_tool_catalog_key(name: &str) -> String {
    let double_chariox = name.starts_with("chariox_chariox_");
    let stripped = name
        .strip_prefix("mcp__chariox__")
        .or_else(|| name.strip_prefix("mcp_chariox_"))
        .or_else(|| name.strip_prefix("chariox_chariox_"))
        .unwrap_or(name);
    let normalized = stripped.replace('.', "_");
    if double_chariox && !normalized.starts_with("chariox_") {
        format!("chariox_{normalized}")
    } else {
        normalized
    }
}

pub fn is_catalog_loader_tool(name: &str) -> bool {
    let key = runtime_tool_catalog_key(name);
    let short = key.strip_prefix("chariox_").unwrap_or(key.as_str());
    matches!(
        short,
        "load_kernel_browser"
            | "request_extension"
            | "list_extensions"
            | "register_mcp"
            | "register_environment"
            | "register_script_path"
            | "register_connector_path"
            | "register_connector_adapter_path"
            | "tools_find"
    )
}

pub fn provider_tool_entry_identity(entry: &crate::history::SessionHistoryEntry) -> String {
    if let Some(merge_key) = entry.merge_key.as_deref() {
        format!("key:{merge_key}")
    } else {
        format!("anon:{}:{}", entry.timestamp_ms, entry.text)
    }
}

fn provider_tool_entry_is_terminal(entry: &crate::history::SessionHistoryEntry) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&entry.text) else {
        return false;
    };
    let status = value
        .get("status")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            value
                .get("state")
                .and_then(|state| state.get("status"))
                .and_then(serde_json::Value::as_str)
        });
    matches!(status, Some("completed" | "error" | "failed" | "cancelled"))
}

/// `chariox.tools.find` can run another tool through `call`. That call is a catalog loader
/// when the tool it runs is one; `None` when `arguments` only search for tools.
fn nested_call_is_catalog_loader(arguments: &serde_json::Value) -> Option<bool> {
    let call = arguments.get("call").filter(|call| !call.is_null())?;
    Some(
        call.get("name")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| is_catalog_loader_tool(name.trim())),
    )
}

pub fn provider_tool_entry_is_catalog_loader(entry: &crate::history::SessionHistoryEntry) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&entry.text) else {
        return false;
    };
    let Some(raw_tool) = value.get("tool").and_then(serde_json::Value::as_str) else {
        return false;
    };
    if raw_tool == "call_mcp_tool" {
        let Some(input) = value.get("input") else {
            return false;
        };
        if input.get("ServerName").and_then(serde_json::Value::as_str) != Some("chariox") {
            return false;
        }
        let Some(target) = input.get("ToolName").and_then(serde_json::Value::as_str) else {
            return false;
        };
        if runtime_tool_catalog_key(target).ends_with("tools_find") {
            let nested = input
                .get("Arguments")
                .or_else(|| input.get("arguments"))
                .and_then(|args| match args {
                    serde_json::Value::String(raw) => {
                        serde_json::from_str::<serde_json::Value>(raw).ok()
                    }
                    other => Some(other.clone()),
                })
                .and_then(|args| nested_call_is_catalog_loader(&args));
            if let Some(is_loader) = nested {
                return is_loader;
            }
        }
        return is_catalog_loader_tool(target);
    }
    if runtime_tool_catalog_key(raw_tool).ends_with("tools_find") {
        if let Some(is_loader) = value.get("input").and_then(nested_call_is_catalog_loader) {
            return is_loader;
        }
    }
    is_catalog_loader_tool(raw_tool)
}

pub fn added_runtime_catalog_tools(
    previous: &[(String, String, serde_json::Value)],
    current: &[(String, String, serde_json::Value)],
) -> std::collections::BTreeSet<String> {
    let previous_keys: std::collections::BTreeSet<String> = previous
        .iter()
        .map(|(name, _, _)| runtime_tool_catalog_key(name))
        .collect();
    current
        .iter()
        .map(|(name, _, _)| runtime_tool_catalog_key(name))
        .filter(|key| !previous_keys.contains(key))
        .collect()
}
