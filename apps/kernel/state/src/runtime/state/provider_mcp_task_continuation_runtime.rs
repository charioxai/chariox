//! MP-08 / MP-10 / MP-11: only a home-admitted intent may replay after catalog reload.
use super::*;

impl KernelRuntimeState {
    pub async fn dispatch_catalog_task_continuation(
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
        if let Some((workflow_run_id, workflow_node_run_id)) = self
            .owned
            .durable_state_store
            .agent_task_workflow(&task.task_id)?
        {
            if !self.owned.workflow_step_is_active(
                &continuation.session_id,
                &workflow_run_id,
                &workflow_node_run_id,
            )? {
                self.owned.cancel_working_workflow_catalog_task(&task)?;
                return Ok(());
            }
        }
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
            let mut context = hidden_system_context;
            if let Some((run, node)) = self.owned.agent_workflow_task_context(&task)? {
                let session = self
                    .owned
                    .session_store
                    .get_session(&continuation.session_id)?;
                if let Some(turn) =
                    super::restart_recovery_runtime::workflow_node_turn_rendered_prompt(
                        &session, &run, &node,
                    )
                {
                    let recovery =
                        super::restart_recovery_runtime::workflow_turn_recovery_context(&turn);
                    if !context.contains(&recovery) {
                        context = super::restart_recovery_runtime::join_restart_recovery_context(
                            &context, &recovery,
                        );
                    }
                }
            }
            let attachment = self.ensure_mcp_continuation_attachment(&continuation)?;
            self.dispatch_task_continuation_with_context(
                &task,
                &attachment,
                continuation.previous_prompt,
                Some(context),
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
    pub async fn continue_catalog_tasks_after_restart(&self) {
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
    pub fn catalog_task_retiring_its_loader(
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
    pub async fn retire_catalog_loader_after_restart(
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
    pub fn withdraw_catalog_continuation_of_cancelled_loader(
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
    pub async fn continue_catalog_task_of_retired_loader(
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
            let _ = self.fail_workflow_catalog_continuation_if_bound(
                &task.room_id,
                &task.agent_id,
                Some(owed.source_prompt()),
                task.provider_run_id.as_deref(),
                &error.to_string(),
            );
            crate::logging::warn_with_fields(
                "durable_state.recovery",
                "a catalog continuation could not go on after the restart",
                serde_json::json!({"room_id": task.room_id, "agent_id": task.agent_id,
                    "task_id": task.task_id, "error": error.to_string()}),
            );
        }
    }

    pub fn cancel_inactive_workflow_catalog_continuation(
        &self,
        session_id: &str,
        agent_id: &str,
        source_prompt_id: &str,
    ) -> Result<bool, DaemonError> {
        let Some(task) = self.owned.durable_state_store.agent_turn_task(
            session_id,
            agent_id,
            source_prompt_id,
        )?
        else {
            return Ok(false);
        };
        let Some((workflow_run_id, workflow_node_run_id)) = self
            .owned
            .durable_state_store
            .agent_task_workflow(&task.task_id)?
        else {
            return Ok(false);
        };
        if self.owned.workflow_step_is_active(
            session_id,
            &workflow_run_id,
            &workflow_node_run_id,
        )? {
            return Ok(false);
        }
        self.owned.cancel_working_workflow_catalog_task(&task)?;
        self.remember_pending_provider_catalog_reload(session_id, agent_id);
        Ok(true)
    }

    pub fn fail_workflow_catalog_continuation_if_bound(
        &self,
        session_id: &str,
        agent_id: &str,
        source_prompt_id: Option<&str>,
        provider_run_id: Option<&str>,
        reason: &str,
    ) -> bool {
        let Some(source_prompt_id) = source_prompt_id else {
            return false;
        };
        let task = self
            .owned
            .durable_state_store
            .agent_tasks(Some(session_id), Some(agent_id))
            .ok()
            .and_then(|tasks| {
                let continuation_id = format!("task-catalog:{source_prompt_id}");
                tasks.into_iter().find(|task| {
                    task.prompt_id == source_prompt_id
                        || task.prompt_id == continuation_id
                        || task.pending_prompt_id.as_deref() == Some(continuation_id.as_str())
                })
            });
        let Some(task) = task else {
            return false;
        };
        let Ok(Some((workflow_run_id, workflow_node_run_id))) = self
            .owned
            .durable_state_store
            .agent_task_workflow(&task.task_id)
        else {
            return false;
        };
        let redacted = crate::secret_redaction::redact_secrets(reason);
        let _ = crate::durable_state::agent_lifecycle::end_failed_turn(
            &self.owned.durable_state_store,
            &task,
            redacted.clone().into_owned(),
        );
        match self.owned.workflow_fail_catalog_continuation_node_run(
            session_id,
            &workflow_run_id,
            &workflow_node_run_id,
            provider_run_id,
            redacted.as_ref(),
        ) {
            Ok(dispatches) => {
                self.spawn_workflow_prompt_dispatches(dispatches);
                true
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.workflow",
                    "failed to fail workflow step after catalog continuation error",
                    serde_json::json!({
                        "session_id": session_id,
                        "workflow_run_id": workflow_run_id,
                        "workflow_node_run_id": workflow_node_run_id,
                        "error": error.to_string(),
                    }),
                );
                false
            }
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
        if let Some((workflow_run_id, workflow_node_run_id)) = self
            .owned
            .durable_state_store
            .agent_task_workflow(&task.task_id)?
        {
            if !self.owned.workflow_step_is_active(
                &task.room_id,
                &workflow_run_id,
                &workflow_node_run_id,
            )? {
                self.owned.cancel_working_workflow_catalog_task(task)?;
                return Ok(());
            }
        }
        let reason = ProviderReloadReason::RuntimeToolCatalog;
        // The person's request is the turn's first prompt row; a steer into it comes later.
        let request = started(source)
            .or_else(|| {
                let root =
                    super::provider_mcp_continuation_runtime::strip_catalog_continuation_prefixes(
                        source,
                    );
                (root != source).then(|| started(root)).flatten()
            })
            .and_then(|event| event.content.clone());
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

    pub fn report_lost_catalog_continuation(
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
    pub fn withdraw_queued_catalog_continuation(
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
    pub fn drop_cancelled_catalog_continuations(&self) -> Result<(), DaemonError> {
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
    pub fn queued_turn_task_is_cancelled(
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

    pub fn workflow_step_is_active(
        &self,
        session_id: &str,
        workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let Some(run) = session.workflow_run(workflow_run_id) else {
            return Ok(false);
        };
        if !matches!(
            run.status(),
            crate::session::WorkflowRunStatus::Created
                | crate::session::WorkflowRunStatus::Running
                | crate::session::WorkflowRunStatus::Waiting
                | crate::session::WorkflowRunStatus::Completing
        ) {
            return Ok(false);
        }
        Ok(run.node_runs().iter().any(|node| {
            node.id() == workflow_node_run_id
                && matches!(
                    node.status(),
                    crate::session::WorkflowNodeRunStatus::Created
                        | crate::session::WorkflowNodeRunStatus::Ready
                        | crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim
                        | crate::session::WorkflowNodeRunStatus::Running
                        | crate::session::WorkflowNodeRunStatus::Waiting
                )
        }))
    }

    fn cancel_working_workflow_catalog_task(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
    ) -> Result<(), DaemonError> {
        if task.state != crate::durable_state::agent_lifecycle::ExecutionState::Working {
            return Ok(());
        }
        self.durable_state_store
            .agent_lifecycle(task.recorded_cancel_initiator().cancel_task(
                task.task_id.clone(),
                task.owner_user_id.clone(),
                task.revision,
            ))?;
        Ok(())
    }

    /// Withdraws any pending in-memory or durable owed catalog continuations belonging to
    /// `workflow_run_id` when the run is stopped or paused between turn end and relaunch.
    pub fn withdraw_workflow_catalog_continuations(
        &self,
        session_id: &str,
        workflow_run_id: &str,
        agent_ids: &[String],
    ) -> Result<(), DaemonError> {
        let mut matching_node_runs = Vec::new();
        for agent_id in agent_ids {
            let mut matching_prompts = std::collections::BTreeSet::new();
            let mut withdrew_catalog_work = false;
            let tasks = self
                .durable_state_store
                .agent_tasks(Some(session_id), Some(agent_id))?;
            for task in tasks {
                let Some((run_id, node_run_id)) = self
                    .durable_state_store
                    .agent_task_workflow(&task.task_id)?
                else {
                    continue;
                };
                if run_id != workflow_run_id {
                    continue;
                }
                matching_node_runs.push(node_run_id);
                matching_prompts.insert(task.task_id.clone());
                let mut cursor = task.prompt_id.as_str();
                loop {
                    matching_prompts.insert(cursor.to_string());
                    let Some(stripped) = cursor.strip_prefix("task-catalog:") else {
                        break;
                    };
                    cursor = stripped;
                }
                if let Some(pending) = task.pending_prompt_id.as_ref() {
                    matching_prompts.insert(pending.clone());
                }
                if OwedCatalogContinuation::of(&task).is_some() {
                    self.cancel_working_workflow_catalog_task(&task)?;
                    withdrew_catalog_work = true;
                }
            }
            if !matching_prompts.is_empty() {
                let removed = {
                    let mut pending = self.pending_mcp_continuations.write();
                    let matches = pending.get(agent_id).is_some_and(|entry| {
                        entry.session_id == session_id
                            && entry
                                .source_prompt_id
                                .as_ref()
                                .is_some_and(|prompt_id| matching_prompts.contains(prompt_id))
                    });
                    if matches {
                        pending.remove(agent_id)
                    } else {
                        None
                    }
                };
                if self
                    .load_armed_catalog_continuation(agent_id)
                    .is_some_and(|record| {
                        record.session_id == session_id
                            && matching_prompts.contains(&record.source_prompt_id)
                    })
                {
                    self.clear_armed_catalog_continuation(agent_id);
                    withdrew_catalog_work = true;
                }
                let reload_reason = if let Some(entry) = removed {
                    self.pending_mcp_continuations.note_changed();
                    Some(entry.reload_reason)
                } else if withdrew_catalog_work {
                    Some(ProviderReloadReason::RuntimeToolCatalog)
                } else {
                    None
                };
                if let Some(reason) = reload_reason {
                    let mut reloads = self.pending_provider_reloads.write();
                    let merged = reloads.get(agent_id).map_or_else(
                        || reason.clone(),
                        |previous| reason.clone().merge(&previous.reason),
                    );
                    reloads.insert(
                        agent_id.to_string(),
                        PendingProviderReload {
                            provisional_meta_activation: false,
                            session_id: session_id.to_string(),
                            agent_id: agent_id.to_string(),
                            reason: merged,
                        },
                    );
                }
            }
        }
        self.clear_workflow_catalog_no_new_tool_rounds(&matching_node_runs);
        Ok(())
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
