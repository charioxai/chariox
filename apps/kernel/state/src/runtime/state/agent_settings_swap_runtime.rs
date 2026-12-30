// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A turn goes on in a new provider process when its agent's settings changed while it ran.
//! The change is written to the agent at once; the process takes it at the next finished step.

use super::agent_settings_change::SettingChange;
use super::*;

#[cfg(unix)]
pub use chariox_kernel_base::boundary_types::HeldSettingsSwap;

impl KernelRuntimeOwnedState {
    /// Whether the run has a tool call open: the provider has not finished that step.
    fn run_has_open_tools(&self, provider_run_id: &str) -> bool {
        self.prompt_activity
            .read()
            .get(provider_run_id)
            .is_some_and(|state| !state.active_tools.is_empty())
    }
}

impl KernelRuntimeOwnedState {
    /// A change that waited for a background command is announced once the process that took it
    /// outputs: its run is not stale, and the change is still pending for its agent.
    pub fn announce_settings_taken_by_run(&self, session_id: &str, provider_run_id: &str) {
        let Ok(run) = self.provider_store.get_run(provider_run_id) else {
            return;
        };
        let Some(agent_id) = run.agent_instance_id() else {
            return;
        };
        if run.settings_stale()
            || run.state() == crate::provider::ProviderRunState::Ended
            || !run.client_interface().is_chariox()
        {
            return;
        }
        if let Some((changes, by)) = self.pending_settings_notices.take(session_id, agent_id) {
            self.announce_settings_change(session_id, agent_id, &changes, &by, false, false);
        }
    }

    /// Running background commands of `provider_run_id` whose processes are still live (row 2882).
    pub fn running_background_calls_for_run(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<Vec<crate::app::RunningBackgroundCall>, DaemonError> {
        Ok(crate::app::live_running_background_calls(
            self.operational_history_store
                .load_provider_tool_entries_for_run(session_id, provider_run_id)?,
            &self.provider_store,
            provider_run_id,
        ))
    }

    /// Whether a `run_in_background` call of the run still has a live process: ending the
    /// provider process ends the call and its notification turn.
    pub fn run_has_running_background_calls(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        Ok(!self
            .running_background_calls_for_run(session_id, provider_run_id)?
            .is_empty())
    }
}

impl KernelRuntimeState {
    /// Called after each batch of a run's output: when the agent's settings changed while this
    /// process ran and its step is finished, ends the process and goes on with the same turn in
    /// a new one. Never ends a process with a tool call, question or permission wait open, and
    /// never one whose turn is ending.
    pub async fn swap_turn_process_at_step_boundary(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let owned = &self.owned;
        let Ok(run) = owned.provider_store.get_run(provider_run_id) else {
            return Ok(false);
        };
        if !run.settings_stale() {
            return Ok(false);
        }
        let Some(agent_id) = run.agent_instance_id().map(str::to_string) else {
            return Ok(false);
        };
        // Output can still arrive from a run whose agent was just removed.
        let Ok(agent) = owned.agent_store.get_agent(&agent_id) else {
            return Ok(false);
        };
        if !owned.run_eligible_for_mid_turn_settings_swap(&run, &agent)
            || owned.run_has_open_tools(provider_run_id)
        {
            return Ok(false);
        }
        let session = owned.session_store.get_session(session_id)?;
        let Some(prompt) = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
        else {
            return Ok(false);
        };
        if prompt.status() != crate::session::PromptStatus::Running
            || prompt.delivery_pending()
            || prompt.is_external()
            || owned.prompt_completion_settlement_pending(provider_run_id)
            || !owned.provider_run_has_active_prompt(session_id, &run)?
        {
            return Ok(false);
        }
        // A continuation repeats the original request, without later steers.
        // Leave this process its turn and apply the change at turn end instead.
        if owned.durable_state_store.turn_has_inbox_steer(
            session_id,
            &agent_id,
            prompt.id(),
            provider_run_id,
        )? {
            return Ok(false);
        }
        // A background command is a child of this process: a new process would end it, and with
        // it the provider's notification turn. The batch just applied may hold its launch row.
        if let Err(error) = self.flush_provider_history(provider_run_id).await {
            crate::logging::warn_with_fields(
                "daemon.provider_output",
                "history flush failed before mid-turn settings swap; deferring swap so the turn still settles",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "error": error.to_string(),
                }),
            );
            return Ok(false);
        }
        if owned.run_has_running_background_calls(session_id, provider_run_id)? {
            return Ok(false);
        }
        self.swap_turn_process(session_id, &agent, &run, &prompt)
            .await?;
        Ok(true)
    }

    async fn swap_turn_process(
        &self,
        session_id: &str,
        agent: &crate::agent::AgentInstance,
        old_run: &crate::provider::RuntimeProviderRun,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        let agent_id = agent.id();
        let adapter_key = old_run.adapter_key().to_string();
        // The old process's native session goes on only under the same account; under another
        // the kernel carries the conversation, whose request the continuation then repeats.
        let keeps_native_session = continues_native_session(agent, old_run);
        if keeps_native_session {
            if let Some(provider_session_id) = old_run.provider_session_id() {
                self.persist_recovered_provider_session(agent, &adapter_key, provider_session_id)?;
            }
        }
        let (changes, by) = owned
            .pending_settings_notices
            .take(session_id, agent_id)
            .unwrap_or_default();
        // Stamp the durable recovery operation before unbinding the turn and retiring old_run,
        // so even if a planned reload commits before `dispatch_prompt_continuation` starts, the
        // successor kernel dispatches a continuation rather than replaying the raw user prompt.
        owned.begin_active_prompt_recovery(session_id, agent_id, prompt.id())?;
        // Unbind the turn before the old process ends, so its exit cannot settle it.
        owned.mark_active_prompt_delivery(
            session_id,
            agent_id,
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Accepted,
            None,
            None,
        )?;
        self.retire_swapped_provider_run(session_id, old_run.id())
            .await?;
        self.continue_settings_swap(
            session_id,
            agent_id,
            prompt,
            old_run.id(),
            keeps_native_session,
            changes,
            by,
        )
        .await
    }

    async fn retire_swapped_provider_run(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        let ended = owned.terminate_run_for_profile_change(session_id, provider_run_id)?;
        owned.clear_active_provider_run_session_pointer(session_id, ended.id())?;
        owned.provider_run_projection.update(ended.clone());
        let _ = self.retire_provider_run_process(ended.id()).await;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn continue_settings_swap(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        fallback_run_id: &str,
        keeps_native_session: bool,
        changes: Vec<SettingChange>,
        by: SettingsOrigin,
    ) -> Result<(), DaemonError> {
        let request_text = (!keeps_native_session).then(|| prompt.prompt().to_string());
        let continued = self
            .dispatch_prompt_continuation(
                session_id,
                agent_id,
                prompt,
                prompt.hidden_system_context().to_string(),
                prompt.attachments().to_vec(),
                |operation_id| settings_continuation_prompt(operation_id, &changes, request_text),
            )
            .await;
        if let Err(failure) = continued {
            // Row 826: a planned reload holding admission closed refuses new submits; hold this
            // continuation for the reload instead of failing the turn visibly.
            #[cfg(unix)]
            if crate::hot_reload::refused_for_reload(&failure.error) {
                let fallback_run_id = failure
                    .started_run_id
                    .unwrap_or_else(|| fallback_run_id.to_string());
                self.hold_settings_swap_refused_for_reload(
                    session_id,
                    agent_id,
                    HeldSettingsSwap {
                        prompt_id: prompt.id().to_string(),
                        fallback_run_id,
                        keeps_native_session,
                        changes,
                        by,
                    },
                );
                return Ok(());
            }
            let message = format!(
                "The turn could not go on with the new settings: {}. Change the settings and send the request again.",
                crate::provider::sanitize_provider_diagnostic(&failure.error.to_string())
            );
            // The turn belongs to the process the continuation started, not to the one the swap
            // ended: settling against the ended one finds the turn bound elsewhere and leaves it.
            let owning_run_id = failure.started_run_id.as_deref().unwrap_or(fallback_run_id);
            self.fail_owned_provider_prompt(session_id, owning_run_id, &message, true)
                .await?;
            return Err(failure.error);
        }
        self.owned
            .announce_settings_change(session_id, agent_id, &changes, &by, false, true);
        Ok(())
    }

    #[cfg(unix)]
    pub async fn resume_held_settings_swap(
        &self,
        session_id: &str,
        agent_id: &str,
        mut held: HeldSettingsSwap,
    ) {
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return;
        };
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .filter(|prompt| {
                prompt.id() == held.prompt_id
                    && prompt.status() == crate::session::PromptStatus::Running
            })
        else {
            let _ = self
                .advance_project_queued_prompt_after_settlement(session_id, agent_id)
                .await;
            return;
        };
        // Another settings change may have landed while the reload held the continuation. Only
        // retire an idle stale interim run (and fold in its pending notice) when that later
        // change is eligible for a mid-turn swap; an `AtTurnEnd` change (such as a cross-provider
        // switch or a leased Claude account without a held credential) keeps the interim run
        // alive until the current turn completes.
        let agent = self.owned.agent_store.get_agent(agent_id).ok();
        let mut kept_at_turn_end_run = false;
        if let Some(stale_run) = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .filter(|run| {
                run.settings_stale()
                    && run.client_interface().is_chariox()
                    && run.state() != crate::provider::ProviderRunState::Ended
            })
        {
            let eligible = agent.as_ref().is_some_and(|agent| {
                self.owned
                    .run_eligible_for_mid_turn_settings_swap(&stale_run, agent)
            });
            if eligible {
                if let Err(error) = self
                    .retire_swapped_provider_run(session_id, stale_run.id())
                    .await
                {
                    crate::logging::warn_with_fields(
                        "daemon.prompt_queue",
                        "failed to retire stale provider run before resuming held settings swap",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": agent_id,
                            "provider_run_id": stale_run.id(),
                            "error": error.to_string(),
                        }),
                    );
                }
            } else {
                kept_at_turn_end_run = true;
            }
        }
        if kept_at_turn_end_run {
            let _ = self
                .owned
                .pending_settings_notices
                .take(session_id, agent_id);
        } else if let Some((more_changes, more_by)) = self
            .owned
            .pending_settings_notices
            .take(session_id, agent_id)
        {
            super::agent_settings_change::merge_setting_changes(&mut held.changes, more_changes);
            held.by = more_by;
        }
        let keeps_native_session = if kept_at_turn_end_run {
            held.keeps_native_session
        } else {
            held.keeps_native_session
                && agent
                    .as_ref()
                    .is_some_and(|agent| self.owned.resumes_latest_native_session(agent))
        };
        let _ = self
            .continue_settings_swap(
                session_id,
                agent_id,
                &prompt,
                &held.fallback_run_id,
                keeps_native_session,
                held.changes,
                held.by,
            )
            .await;
    }
}

/// Whether the agent's next process goes on with the native session `old_run` ran the turn in.
/// An id alone does not say so: a switch back to an earlier account restores that account's
/// remembered session, which has not seen this turn.
pub fn continues_native_session(
    agent: &crate::agent::AgentInstance,
    old_run: &crate::provider::RuntimeProviderRun,
) -> bool {
    let stored = agent
        .provider_resume_state()
        .provider_session_id(old_run.adapter_key());
    let same_account = crate::account_profile::provider_account_selection_for_run(old_run)
        == agent.provider_account_profile()
        || old_run.account_profile() == agent.provider_account_profile();
    if same_account {
        stored.is_some() || old_run.provider_session_id().is_some()
    } else {
        stored.is_some() && stored == super::context_handoff::native_session_id(old_run)
    }
}

/// The note a turn goes on with in its new process. It starts like a restart's, so the
/// transcript scan of a restart that interrupts the swap recognises the operation.
fn settings_continuation_prompt(
    operation_id: &str,
    changes: &[SettingChange],
    request: Option<String>,
) -> String {
    let changed = changes
        .iter()
        .map(|change| {
            if change.has_same_label() {
                format!("{} changed", change.field)
            } else {
                format!("{} {} -> {}", change.field, change.old, change.new)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let changed = if changed.is_empty() {
        String::new()
    } else {
        format!(" ({changed})")
    };
    let mut note = format!(
        "[Chariox recovery operation {operation_id}] Your settings changed{changed}. Continue the active task from the current state. Do not repeat completed tool calls or external side effects."
    );
    if let Some(request) = request {
        note.push_str("\n\nThe request you are working on:\n");
        note.push_str(&request);
    }
    note
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_continuation_names_the_changes_and_repeats_the_request_only_for_a_new_conversation() {
        let changes = vec![SettingChange::new("model", "haiku", "sonnet")];
        let native = settings_continuation_prompt("op-1", &changes, None);
        assert!(native.starts_with(
            "[Chariox recovery operation op-1] Your settings changed (model haiku -> sonnet)."
        ));
        assert!(!native.contains("The request you are working on"));
        let carried = settings_continuation_prompt("op-1", &changes, Some("fix the bug".into()));
        assert!(carried.ends_with("The request you are working on:\nfix the bug"));

        let same_label_account = vec![SettingChange::with_ids(
            "account",
            "Claude",
            "Claude",
            "claude\0acct-a",
            "claude\0acct-b",
        )];
        let note = settings_continuation_prompt("op-2", &same_label_account, None);
        assert!(
            note.starts_with(
                "[Chariox recovery operation op-2] Your settings changed (account changed)."
            ),
            "same-label account switch must not say Claude -> Claude: {note}"
        );
        assert!(!note.contains("acct-a") && !note.contains("acct-b"));
    }
}
