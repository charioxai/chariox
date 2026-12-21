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
            self.continue_owed_catalog_task(&task).await;
        }
    }

    /// The task whose continuation retires this loader prompt, still active after a restart: the
    /// task was bound to the continuation, which proves the loader turn ended, or a retirement
    /// already admitted the continuation. An owner's cancellation of a turn that was only bound
    /// stays a cancellation.
    pub(super) fn catalog_task_retiring_its_loader(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Option<crate::durable_state::agent_lifecycle::AgentTaskExecution> {
        let tasks = self
            .owned
            .durable_state_store
            .agent_tasks(Some(room), Some(agent))
            .ok()?;
        tasks
            .into_iter()
            .find(|task| match OwedCatalogContinuation::of(task) {
                Some(OwedCatalogContinuation::Admitted(source)) => source == prompt.id(),
                Some(OwedCatalogContinuation::Bound(source)) => {
                    source == prompt.id()
                        && prompt.status() != crate::session::PromptStatus::Cancelling
                }
                None => false,
            })
    }

    /// Retires the loader prompt of `task` after a restart, without resuming it on the provider,
    /// and lets the continuation go on. The task takes the continuation as its turn first: from
    /// that write on, a stop anywhere in the retirement is still known as this retirement by the
    /// next recovery, and never as an owner's cancellation of the loader prompt.
    pub(super) async fn retire_catalog_loader_after_restart(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
    ) -> Result<(), DaemonError> {
        if let Some(OwedCatalogContinuation::Bound(source)) = OwedCatalogContinuation::of(task) {
            self.owned.durable_state_store.agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::BeginContinuation {
                    task: task.task_id.clone(),
                    room: room.into(),
                    agent: agent.into(),
                    prompt: format!("task-catalog:{source}"),
                    run: None,
                    now: crate::session::unix_epoch_ms(),
                },
            )?;
        }
        self.end_handed_off_local_prompt_after_restart(room, agent, prompt)
            .await
    }

    /// The kernel stopped while the loader prompt of a task bound to its continuation was being
    /// cancelled. The cancellation ends the task with it, as it would have without the stop, so no
    /// later recovery takes the cancelled request up again.
    pub(super) fn withdraw_catalog_continuation_of_cancelled_loader(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        self.owned.cancel_task_owing_catalog_continuation(
            room,
            agent,
            |owed| matches!(owed, OwedCatalogContinuation::Bound(source) if source == prompt.id()),
        )
    }

    /// Restart recovery retired the loader prompt of a task bound to its continuation. The
    /// continuation, which waited for that prompt to leave, goes on now.
    pub(super) async fn continue_catalog_task_of_retired_loader(
        &self,
        room: &str,
        agent: &str,
        loader_prompt: &str,
    ) {
        let tasks = match self
            .owned
            .durable_state_store
            .agent_tasks(Some(room), Some(agent))
        {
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
        for task in tasks.iter().filter(|task| {
            OwedCatalogContinuation::of(task)
                .is_some_and(|owed| owed.source_prompt() == loader_prompt)
        }) {
            self.continue_owed_catalog_task(task).await;
        }
    }

    async fn continue_owed_catalog_task(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
    ) {
        let Some(owed) = OwedCatalogContinuation::of(task) else {
            return;
        };
        if let Err(error) = self.continue_catalog_task_after_restart(task, owed).await {
            crate::logging::warn_with_fields(
                "durable_state.recovery",
                "a catalog continuation could not go on after the restart",
                serde_json::json!({"room_id": task.room_id, "agent_id": task.agent_id,
                    "task_id": task.task_id, "error": error.to_string()}),
            );
        }
    }

    async fn continue_catalog_task_after_restart(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
        owed: OwedCatalogContinuation<'_>,
    ) -> Result<(), DaemonError> {
        let source = owed.source_prompt();
        let continuation_id = format!("task-catalog:{source}");
        let session = self.owned.session_store.get_session(&task.room_id)?;
        // The loader prompt is still active: this recovery retires it first, then continues.
        if session
            .active_prompt_for_agent(&task.agent_id)
            .is_some_and(|prompt| prompt.id() == source)
        {
            return Ok(());
        }
        // Already a prompt of the Room: restart recovery carries it like any other.
        if session
            .active_prompt_for_agent(&task.agent_id)
            .is_some_and(|prompt| prompt.id() == continuation_id)
            || session
                .queued_prompts_for_agent(&task.agent_id)
                .is_some_and(|queued| queued.iter().any(|prompt| prompt.id() == continuation_id))
        {
            return Ok(());
        }
        let history = self
            .owned
            .operational_history_store
            .load_session_events(&task.room_id, Some(&task.agent_id))?;
        let started = |prompt: &str| {
            history.iter().find(|event| {
                event.kind == crate::history::HistoryEventKind::UserPrompt
                    && event.prompt_id.as_deref() == Some(prompt)
            })
        };
        // An admitted continuation that started is a turn of the Room; its end settles the task.
        if matches!(owed, OwedCatalogContinuation::Admitted(_))
            && started(&continuation_id).is_some()
        {
            return Ok(());
        }
        let reason = ProviderReloadReason::RuntimeToolCatalog;
        // The person's request is the turn's first prompt row; a steer into it comes later.
        let request = started(source).and_then(|event| event.content.clone());
        let continuation = PendingMcpContinuation {
            session_id: task.room_id.clone(),
            agent_id: task.agent_id.clone(),
            source_prompt_id: Some(source.to_string()),
            mcp_name: reason.label().to_string(),
            previous_prompt: request.clone().unwrap_or_default(),
            reload_reason: reason,
            added_runtime_tools: std::collections::BTreeSet::new(),
            armed_provider_tool_keys: std::collections::BTreeSet::new(),
            armed_provider_output_chars: 0,
        };
        let Some(request) = request else {
            self.report_lost_catalog_continuation(&continuation, task.provider_run_id.clone());
            return Err(crate::durable_state::agent_lifecycle::error(
                "the request of the loader turn is not in the Room history",
            ));
        };
        let mut context = super::provider_mcp_continuation_runtime::catalog_continuation_context(
            &continuation.mcp_name,
        )?;
        // The history row is only the visible part of a workflow node's turn; the node's
        // instructions and output contract come from the turn its run recorded.
        if let Some((run, node)) = self.owned.agent_workflow_task_context(task)? {
            let Some(turn) = super::restart_recovery_runtime::workflow_node_turn_rendered_prompt(
                &session, &run, &node,
            ) else {
                self.report_lost_catalog_continuation(&continuation, task.provider_run_id.clone());
                return Err(crate::durable_state::agent_lifecycle::error(
                    "the workflow node turn of the loader turn is not recorded",
                ));
            };
            context = super::restart_recovery_runtime::join_restart_recovery_context(
                &context,
                &super::restart_recovery_runtime::workflow_turn_recovery_context(&turn),
            );
        }
        let kernel = self.with_room_provider_origin(None, None);
        match owed {
            OwedCatalogContinuation::Bound(_) => {
                kernel
                    .dispatch_catalog_task_continuation(continuation, None, context)
                    .await
            }
            OwedCatalogContinuation::Admitted(_) => {
                let attachment = self.ensure_mcp_continuation_attachment(&continuation)?;
                kernel
                    .dispatch_admitted_task_continuation(task, &attachment, request, Some(context))
                    .await
            }
        }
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

impl KernelRuntimeOwnedState {
    /// The queued entry `prompt_id` is about to leave the Room without starting. When it is the
    /// catalog continuation a loader turn's task is owed, the task ends with it first: an entry
    /// that never started leaves no history row, so a task still Working would make the next
    /// restart take the removed entry for one the Room never recorded and submit it again.
    pub(super) fn withdraw_queued_catalog_continuation(
        &self,
        room: &str,
        agent: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        self.cancel_task_owing_catalog_continuation(room, agent, |owed| {
            prompt_id.strip_prefix("task-catalog:") == Some(owed.source_prompt())
        })
    }

    /// Restart recovery, before any queue head is read: drops every queued catalog continuation
    /// whose task is Cancelled. The owner's cancellation of the entry ends its task and then
    /// removes the entry; a kernel stop between those writes left the entry queued. It leaves
    /// without starting, as the owner asked, and without a history row or an echo.
    pub(super) fn drop_cancelled_catalog_continuations(&self) -> Result<(), DaemonError> {
        let queued: Vec<(String, String, String)> = self
            .session_store
            .read()
            .all_session_refs()
            .flat_map(|session| {
                session
                    .prompt_states()
                    .iter()
                    .flat_map(|(agent, prompt_state)| {
                        prompt_state
                            .queued_prompts()
                            .iter()
                            .filter(|prompt| prompt.id().starts_with("task-catalog:"))
                            .map(|prompt| {
                                (
                                    session.id().to_owned(),
                                    agent.clone(),
                                    prompt.id().to_owned(),
                                )
                            })
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        for (room, agent, id) in queued {
            let cancelled = self
                .durable_state_store
                .agent_tasks(Some(&room), Some(&agent))?
                .iter()
                .any(|task| {
                    task.state == crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
                        && (task.prompt_id == id || task.pending_prompt_id.as_deref() == Some(&id))
                });
            if !cancelled {
                continue;
            }
            let session = self.session_store.get_session(&room)?;
            if self
                .prompt_state_owner
                .remove_queued_prompt(&session, &agent, &id)
                .is_some()
            {
                self.mirror_prompt_owner_agent_state(&room, &agent)?;
            }
        }
        Ok(())
    }

    /// Whether the task the queued `prompt_id` runs or continues is durably Cancelled.
    pub(super) fn queued_turn_task_is_cancelled(
        &self,
        room: &str,
        agent: &str,
        prompt_id: &str,
    ) -> Result<bool, DaemonError> {
        Ok(self
            .durable_state_store
            .agent_turn_or_continuation_task(room, agent, prompt_id)?
            .is_some_and(|task| {
                task.state == crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
            }))
    }

    /// Cancels the task of `room`'s `agent` whose owed continuation `owes` matches, as a
    /// compare-and-set on the revision read here, by whom its turn's cancellation was noted from.
    fn cancel_task_owing_catalog_continuation(
        &self,
        room: &str,
        agent: &str,
        owes: impl Fn(OwedCatalogContinuation<'_>) -> bool,
    ) -> Result<(), DaemonError> {
        let Some(task) = self
            .durable_state_store
            .agent_tasks(Some(room), Some(agent))?
            .into_iter()
            .find(|task| OwedCatalogContinuation::of(task).is_some_and(&owes))
        else {
            return Ok(());
        };
        self.durable_state_store
            .agent_lifecycle(task.recorded_cancel_initiator().cancel_task(
                task.task_id,
                task.owner_user_id,
                task.revision,
            ))?;
        Ok(())
    }
}

/// The catalog continuation a tool-loader turn's task is still owed, by the loader turn's prompt.
#[derive(Clone, Copy)]
enum OwedCatalogContinuation<'a> {
    /// Settlement bound the task to it.
    Bound(&'a str),
    /// A recovery admitted it to the task; the kernel may have stopped before the Room recorded
    /// its prompt.
    Admitted(&'a str),
}

impl<'a> OwedCatalogContinuation<'a> {
    fn of(task: &'a crate::durable_state::agent_lifecycle::AgentTaskExecution) -> Option<Self> {
        if task.state != crate::durable_state::agent_lifecycle::ExecutionState::Working
            || task.wait.is_some()
        {
            return None;
        }
        match task.pending_prompt_id.as_deref() {
            Some(pending) => (pending.strip_prefix("task-catalog:")
                == Some(task.prompt_id.as_str()))
            .then_some(Self::Bound(&task.prompt_id)),
            None => task
                .prompt_id
                .strip_prefix("task-catalog:")
                .map(Self::Admitted),
        }
    }

    fn source_prompt(self) -> &'a str {
        match self {
            Self::Bound(source) | Self::Admitted(source) => source,
        }
    }
}
