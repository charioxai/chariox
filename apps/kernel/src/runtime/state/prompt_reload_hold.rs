//! Row 741: work a planned reload's closed admission held instead of refusing. A reload that
//! commits leaves it to the next kernel's restart recovery; one that opens admission again
//! starts it here.
use super::*;
use crate::hot_reload::{HeldForReload, HeldForReloadWork};

impl KernelRuntimeState {
    /// The serving runtime starts what a reload held when that reload opens admission again.
    pub(crate) fn start_work_held_for_reload_on_reopen(&self) {
        let state = self.clone();
        let runtime = tokio::runtime::Handle::current();
        crate::hot_reload::start_held_with(move |held| {
            for held in held {
                let state = state.clone();
                runtime.spawn(async move { state.start_held_for_reload(held).await });
            }
        });
    }

    async fn start_held_for_reload(&self, held: HeldForReload) {
        match held.work {
            HeldForReloadWork::QueuedPrompt => {}
            HeldForReloadWork::PromotedPrompt { prompt_id } => {
                if let Some(dispatch) = self.dispatch_of_prompt_held_for_reload(
                    &held.session_id,
                    &held.agent_id,
                    &prompt_id,
                ) {
                    if let Err(error) = self.enqueue_prompt_dispatch(&dispatch).await {
                        let _ = self.fail_prompt_dispatch(dispatch, error).await;
                    }
                    return;
                }
            }
            HeldForReloadWork::SettingsSwap(swap) => {
                self.resume_held_settings_swap(&held.session_id, &held.agent_id, swap)
                    .await;
                return;
            }
        }
        // The queue head was never promoted, or the held prompt ended meanwhile: the queue
        // starts as after any settlement.
        let _ = self
            .advance_project_queued_prompt_after_settlement(&held.session_id, &held.agent_id)
            .await;
    }

    /// The held prompt is still the agent's active turn: it is submitted again as it was
    /// promoted, on the run its delivery was marked for.
    fn dispatch_of_prompt_held_for_reload(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Option<crate::app::KernelPromptDispatch> {
        let session = self.owned.session_store.get_session(session_id).ok()?;
        let prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .filter(|prompt| prompt.id() == prompt_id)?;
        let provider_run_id = prompt
            .durable_delivery_provider_run_id()
            .map(str::to_string)
            .or_else(|| {
                self.owned
                    .provider_store
                    .get_run_for_agent(session_id, agent_id)
                    .map(|run| run.id().to_string())
            })?;
        Some(super::restart_recovery_runtime::restart_recovery_dispatch(
            session_id,
            agent_id,
            provider_run_id,
            &prompt,
        ))
    }

    /// A promoted prompt whose submit the reload refused stays the agent's active turn:
    /// cancelling it would lose the person's message. The refusal comes before the submit's
    /// pre-send mark, which shares its admission, so the prompt is still Accepted: a successor
    /// kernel's restart recovery submits it, or this kernel does when the reload opens
    /// admission again.
    pub(super) fn hold_prompt_refused_for_reload(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) {
        crate::logging::info_with_fields(
            "daemon.prompt_queue",
            "prompt held for a planned reload instead of failing",
            serde_json::json!({
                "session_id": dispatch.session_id,
                "agent_id": dispatch.agent_id,
                "prompt_id": dispatch.prompt_id,
                "provider_run_id": dispatch.provider_run_id,
            }),
        );
        crate::hot_reload::hold_for_reload(HeldForReload {
            session_id: dispatch.session_id.clone(),
            agent_id: dispatch.agent_id.clone(),
            work: HeldForReloadWork::PromotedPrompt {
                prompt_id: dispatch.prompt_id.clone(),
            },
        });
    }

    /// Row 826: a mid-turn settings swap whose continuation the reload refused keeps the turn
    /// active instead of failing it visibly. The refusal comes before the submit's pre-send mark,
    /// so the turn stays Accepted with its recovery operation id stamped: a successor kernel's
    /// restart recovery dispatches a continuation on the agent's new settings (rather than
    /// replaying the raw user prompt), or this kernel continues it when admission opens again.
    pub(super) fn hold_settings_swap_refused_for_reload(
        &self,
        session_id: &str,
        agent_id: &str,
        swap: super::HeldSettingsSwap,
    ) {
        crate::logging::info_with_fields(
            "daemon.prompt_queue",
            "settings swap continuation held for a planned reload instead of failing",
            serde_json::json!({
                "session_id": session_id,
                "agent_id": agent_id,
                "prompt_id": swap.prompt_id,
                "provider_run_id": swap.fallback_run_id,
            }),
        );
        crate::hot_reload::hold_for_reload(HeldForReload {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            work: HeldForReloadWork::SettingsSwap(swap),
        });
    }
}

#[cfg(test)]
#[path = "prompt_reload_hold_tests.rs"]
mod tests;
