//! MP-08 / MP-10 / MP-11: only a home-admitted intent may replay after catalog reload.
use super::*;

impl KernelRuntimeState {
    pub(super) async fn dispatch_catalog_task_continuation(
        &self,
        continuation: PendingMcpContinuation,
        previous_provider_run_id: Option<String>,
        hidden_system_context: String,
    ) -> Result<(), DaemonError> {
        // Only the exact source task's committed intent can replay a turn.
        // Refreshing a catalog never clears an owner-visible blocked task.
        let source_task = self
            .owned
            .durable_state_store
            .agent_tasks(Some(&continuation.session_id), Some(&continuation.agent_id))?
            .into_iter()
            .find(|task| continuation.source_prompt_id.as_deref() == Some(task.prompt_id.as_str()));
        let Some(mut task) = source_task else {
            // MP-08/MP-10/MP-11: a worker cannot mint a home task or
            // replay an unbound prompt. Surface the lost intent through
            // the existing terminal/history projection instead of silence.
            self.report_lost_catalog_continuation(&continuation, previous_provider_run_id);
            return Err(crate::durable_state::agent_lifecycle::error(
                "catalog continuation home-owned task intent is missing",
            ));
        };
        // The Claude Stop hook ends a turn without the managed settlement, so the
        // loader turn's task may still be unsettled when its idle agent gets here.
        if task.state == crate::durable_state::agent_lifecycle::ExecutionState::Working {
            task = self.owned.prepare_catalog_continuation(
                &continuation.session_id,
                &continuation.agent_id,
                &task.prompt_id,
                task.provider_run_id.as_deref().unwrap_or_default(),
            )?;
        }
        if task.state == crate::durable_state::agent_lifecycle::ExecutionState::Working
            && task.wait.is_none()
            && task.pending_prompt_id.as_deref()
                == Some(format!("task-catalog:{}", task.prompt_id).as_str())
        {
            let attachment = self.ensure_mcp_continuation_attachment(&continuation)?;
            self.dispatch_task_continuation_with_context(
                &task,
                &attachment,
                continuation.previous_prompt,
                Some(hidden_system_context),
            )
            .await?;
            return Ok(());
        }
        // The agent was told the request would continue. An owner hold keeps
        // it from doing so; any other task that cannot resume breaks that
        // promise and must say so instead of leaving the Room idle.
        let owner_hold = matches!(
            task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Blocked
                | crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
        ) || task.wait.is_some()
            || task.pending_prompt_id.is_some();
        if !owner_hold {
            self.report_lost_catalog_continuation(&continuation, previous_provider_run_id);
            return Err(crate::durable_state::agent_lifecycle::error(
                "catalog continuation task is no longer waiting for its refresh",
            ));
        }
        Ok(())
    }

    /// Row 664: a loader turn's agent ended its turn because the kernel promised to refresh its
    /// tools and continue the request, and the turn's task names that continuation. The promise
    /// itself lived only in the stopped program, so the request never went on and the task later
    /// ended as interrupted. A restarted kernel keeps it from the task. The provider it starts
    /// lists the current tools, so nothing is reloaded first.
    pub(super) async fn continue_catalog_tasks_after_restart(&self) {
        let tasks = match self.owned.durable_state_store.agent_tasks_to_sweep() {
            Ok(tasks) => tasks,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "durable_state.recovery",
                    "could not list the tasks waiting for a catalog continuation",
                    serde_json::json!({"error": error.to_string()}),
                );
                return;
            }
        };
        for task in tasks {
            let continuation = format!("task-catalog:{}", task.prompt_id);
            if task.state != crate::durable_state::agent_lifecycle::ExecutionState::Working
                || task.wait.is_some()
                || task.pending_prompt_id.as_deref() != Some(continuation.as_str())
            {
                continue;
            }
            if let Err(error) = self.continue_catalog_task_after_restart(&task).await {
                crate::logging::warn_with_fields(
                    "durable_state.recovery",
                    "a catalog continuation could not go on after the restart",
                    serde_json::json!({"room_id": task.room_id, "agent_id": task.agent_id,
                        "task_id": task.task_id, "error": error.to_string()}),
                );
            }
        }
    }

    async fn continue_catalog_task_after_restart(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(&task.room_id)?;
        // Already a prompt of the Room: restart recovery carries it like any other.
        let pending = task.pending_prompt_id.as_deref();
        if session
            .active_prompt_for_agent(&task.agent_id)
            .is_some_and(|prompt| Some(prompt.id()) == pending)
            || session
                .queued_prompts_for_agent(&task.agent_id)
                .is_some_and(|queued| queued.iter().any(|prompt| Some(prompt.id()) == pending))
        {
            return Ok(());
        }
        let reason = ProviderReloadReason::RuntimeToolCatalog;
        // The person's request is the turn's first prompt row; a steer into it comes later.
        let request = self
            .owned
            .operational_history_store
            .load_session_events(&task.room_id, Some(&task.agent_id))?
            .into_iter()
            .find(|event| {
                event.kind == crate::history::HistoryEventKind::UserPrompt
                    && event.prompt_id.as_deref() == Some(task.prompt_id.as_str())
            })
            .and_then(|event| event.content);
        let continuation = PendingMcpContinuation {
            session_id: task.room_id.clone(),
            agent_id: task.agent_id.clone(),
            source_prompt_id: Some(task.prompt_id.clone()),
            mcp_name: reason.label().to_string(),
            previous_prompt: request.clone().unwrap_or_default(),
            reload_reason: reason,
        };
        if request.is_none() {
            self.report_lost_catalog_continuation(&continuation, task.provider_run_id.clone());
            return Err(crate::durable_state::agent_lifecycle::error(
                "the request of the loader turn is not in the Room history",
            ));
        }
        let context = super::provider_mcp_continuation_runtime::catalog_continuation_context(
            &continuation.mcp_name,
        )?;
        self.with_room_provider_origin(None, None)
            .dispatch_catalog_task_continuation(continuation, None, context)
            .await
    }

    pub(super) fn report_lost_catalog_continuation(
        &self,
        continuation: &PendingMcpContinuation,
        previous_provider_run_id: Option<String>,
    ) {
        // Keep the source run ID: home may still be bound to that run.
        let run = previous_provider_run_id
            .or_else(|| {
                self.owned
                    .provider_store
                    .get_run_for_agent(&continuation.session_id, &continuation.agent_id)
                    .map(|run| run.id().to_string())
            })
            .unwrap_or_else(|| "kernel-catalog-reload".into());
        let message = "Tools were refreshed, but Chariox could not safely continue the interrupted request. Send the request again.";
        self.owned.record_provider_failure_output(
            &continuation.session_id,
            &run,
            &continuation.agent_id,
            message,
        );
    }
}
