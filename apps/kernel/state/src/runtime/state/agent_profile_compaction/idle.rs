// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Shorten long idle Assistant/phone conversations at 55 minutes while
//! Claude's one-hour prompt cache is still warm, avoiding cold-cache cost.
//! The regular process sweep also sees parked sessions, which resume on submit.
use super::{
    KernelRuntimeState, ProviderRunState, ProviderUtilityExecutionPolicy, RuntimeProviderRun,
    COMPACT_COMMAND, COMPACT_TIMEOUT,
};
use crate::provider::ProviderUtilityAdmission;

const CACHE_MS: u64 = 3_300_000;
const LONG_CONTEXT: u64 = 100_000;

impl KernelRuntimeState {
    pub(in crate::runtime::state) fn schedule_idle_compaction(&self, now_ms: u64) {
        // Even a poll that reads nothing touches last_activity_at_ms. Only
        // actual output moves the cache clock of an attached conversation.
        let candidates: Vec<_> = self
            .owned
            .provider_store
            .read()
            .iter_runs()
            .filter(|run| {
                run.adapter_key() == "claude"
                    && matches!(
                        run.state(),
                        ProviderRunState::Running | ProviderRunState::Parked
                    )
                    && run.last_output_at_ms() != 0
                    && now_ms.saturating_sub(run.last_output_at_ms()) >= CACHE_MS
                    && run.usage().context_tokens.unwrap_or_default() > LONG_CONTEXT
                    && crate::provider::provider_run_uses_structured_prompt_io(run)
            })
            .cloned()
            .collect();
        let mut attempts = self
            .owned
            .idle_compaction_attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // /compact does not necessarily return usage. Try once per last output,
        // even on failure, so an unchanged count cannot drive a retry loop.
        attempts.retain(|id, _| candidates.iter().any(|r| r.id() == id));
        for run in candidates {
            if attempts.get(run.id()) == Some(&run.last_output_at_ms())
                || !self.can_compact_at_rest(&run)
            {
                continue;
            }
            attempts.insert(run.id().to_owned(), run.last_output_at_ms());
            let runtime = self.clone();
            tokio::spawn(async move { runtime.compact_at_rest(run).await });
        }
    }

    async fn compact_at_rest(&self, run: RuntimeProviderRun) {
        let current = self.clone();
        let candidate = run.clone();
        let admission = ProviderUtilityAdmission::new(move || {
            if !current.can_compact_at_rest(&candidate) {
                return Err(crate::error::DaemonError::LocalTransport {
                    operation: "compact idle session",
                    message: "the agent is no longer idle".into(),
                });
            }
            Ok(Box::new(()))
        });
        let result = self
            .run_structured_provider_utility_prompt(
                run.clone(),
                COMPACT_COMMAND.to_owned(),
                String::new(),
                COMPACT_TIMEOUT,
                ProviderUtilityExecutionPolicy::SessionCommand,
                Some(admission),
                None,
            )
            .await;
        match result {
            Ok(_) => {
                tracing::info!(run = run.id(), "compacted idle Claude session");
                if self.can_compact_at_rest(&run) {
                    self.prepare_post_compaction_in_pause(&run).await;
                }
            }
            Err(error) => {
                tracing::warn!(run = run.id(), %error, "idle Claude compaction stopped")
            }
        }
    }

    async fn prepare_post_compaction_in_pause(&self, run: &RuntimeProviderRun) {
        let Some(agent_id) = run.agent_instance_id() else {
            return;
        };
        if !self.can_compact_at_rest(run) {
            return;
        }
        let session_id = run.session_id().to_string();
        let agent_id = agent_id.to_string();
        let runtime_check = self.clone();
        let run_for_prepare = run.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            if !runtime_check.can_compact_at_rest(&run_for_prepare) {
                return Ok(None);
            }
            runtime_check
                .owned
                .prepare_post_compaction_handoff(&run_for_prepare)
        })
        .await;
        let Ok(Ok(Some(handoff))) = prepared else {
            return;
        };
        if !handoff.needs_brief()
            || !super::super::context_handoff::brief_refresh::writes_handoff_briefs(run)
            || !self.can_compact_at_rest(run)
        {
            return;
        }
        if !self
            .owned
            .pending_agent_context_handoffs
            .begin_brief_fold(&session_id, &agent_id)
        {
            return;
        }
        let stop = crate::provider::UtilityStop::default();
        let watcher_stop = stop.clone();
        let watcher_runtime = self.clone();
        let watcher_run = run.clone();
        let watcher = tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                if !watcher_runtime.can_compact_at_rest(&watcher_run) {
                    watcher_stop.stop();
                    break;
                }
            }
        });
        let runtime = self.clone();
        let candidate = run.clone();
        let updated = self
            .with_current_handoff_brief_until_stopped(
                &self.owned,
                handoff,
                &session_id,
                &agent_id,
                "",
                run,
                move || runtime.can_compact_at_rest(&candidate),
                Some(stop),
            )
            .await;
        watcher.abort();
        if self.can_compact_at_rest(run) {
            self.owned
                .pending_agent_context_handoffs
                .set(&session_id, &agent_id, updated);
        }
        self.owned
            .pending_agent_context_handoffs
            .end_brief_fold(&session_id, &agent_id);
    }

    fn can_compact_at_rest(&self, run: &RuntimeProviderRun) -> bool {
        let Some(agent_id) = run.agent_instance_id() else {
            return false;
        };
        let Ok(session) = self.owned.session_store.get_session(run.session_id()) else {
            return false;
        };
        let assistant = session.assistant().is_some()
            && self
                .owned
                .agent_store
                .get_agent(agent_id)
                .is_ok_and(|agent| !agent.is_sub_agent() && !agent.archived());
        let phone = self
            .owner_call_agent_ref()
            .is_some_and(|bound| bound.session_id == session.id() && bound.agent_id == agent_id);
        (assistant || phone)
            && !self.owned.calls.call_open()
            && !self.owned.calls.agent_on_call()
            && self.owned.device.talk().is_none()
            && !self
                .voice_conversations()
                .has_live_conversation(run.owner_user_id())
            && self.owned.runtime_tool_call_activity.active_count(run.id()) == 0
            && self
                .owned
                .prompt_state_owner
                .idle_for_maintenance(&session, agent_id)
            && self
                .owned
                .provider_store
                .get_run_for_agent(session.id(), agent_id)
                .is_some_and(|live| {
                    live.id() == run.id() && live.last_output_at_ms() == run.last_output_at_ms()
                })
    }
}
