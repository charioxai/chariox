use super::*;

impl KernelRuntimeState {
    pub async fn inject_metaagent_agent_lifecycle_event_for_agents(
        &self,
        session_id: &str,
        agents: &[crate::agent::AgentInstance],
        kind: &str,
    ) -> Result<(), DaemonError> {
        let mut agents_by_owner =
            std::collections::BTreeMap::<String, Vec<&crate::agent::AgentInstance>>::new();
        for agent in agents.iter().filter(|agent| !agent.is_metaagent()) {
            agents_by_owner
                .entry(agent.owner_user_id().to_string())
                .or_default()
                .push(agent);
        }
        let mut dispatches = WorkflowPromptDispatches::default();
        for (owner_user_id, agents) in agents_by_owner {
            let Some(metaagent) = self
                .owned
                .agent_store
                .get_session_agents(session_id)
                .into_iter()
                .find(|agent| agent.is_metaagent() && agent.owner_user_id() == owner_user_id)
            else {
                continue;
            };
            let agent_refs = agents
                .iter()
                .map(|agent| agent.agent_ref().to_string())
                .collect::<Vec<_>>();
            let preview_refs = agent_refs
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let omitted = agent_refs.len().saturating_sub(12);
            let title = match kind {
                "agents.spawned" => format!("{} agents were spawned", agent_refs.len()),
                _ => format!("{} agents changed", agent_refs.len()),
            };
            let summary = match kind {
                "agents.spawned" => {
                    if omitted == 0 {
                        format!(
                            "{} regular agents were spawned by the user in this session: {preview_refs}.",
                            agent_refs.len()
                        )
                    } else {
                        format!(
                            "{} regular agents were spawned by the user in this session: {preview_refs}, and {omitted} more.",
                            agent_refs.len()
                        )
                    }
                }
                _ => format!(
                    "{} regular agents had lifecycle event `{kind}` in this session.",
                    agent_refs.len()
                ),
            };
            let source_attachment_id =
                crate::scheduler::runtime::workflow_prompt_source_attachment_id(&format!(
                    "metaagent-{kind}-{}",
                    agents.first().map(|agent| agent.id()).unwrap_or("batch")
                ));
            dispatches.extend(self.owned.metaagent_event_prompt_for_metaagent(
                session_id,
                &metaagent,
                kind,
                None,
                &source_attachment_id,
                title,
                summary,
                serde_json::json!({
                    "agent_count": agent_refs.len(),
                    "agents": agents.iter().map(|agent| {
                        serde_json::json!({
                            "id": agent.id(),
                            "ref": agent.agent_ref(),
                            "alias": agent.alias(),
                            "owner_user_id": agent.owner_user_id(),
                        })
                    }).collect::<Vec<_>>(),
                    "kind": kind,
                }),
                "agents".to_string(),
            ));
        }
        self.spawn_workflow_prompt_dispatches(dispatches);
        Ok(())
    }

    pub async fn inject_metaagent_agent_lifecycle_event_for_agent(
        &self,
        session_id: &str,
        agent: &crate::agent::AgentInstance,
        kind: &str,
    ) -> Result<(), DaemonError> {
        let title = match kind {
            "agent.spawned" => format!("Agent `{}` was spawned", agent.agent_ref()),
            "agent.deleted" => format!("Agent `{}` was deleted", agent.agent_ref()),
            _ => format!("Agent `{}` changed", agent.agent_ref()),
        };
        let summary = match kind {
            "agent.spawned" => format!(
                "A regular agent `{}` was spawned by the user in this session.",
                agent.agent_ref()
            ),
            "agent.deleted" => format!(
                "A regular agent `{}` was deleted by the user in this session.",
                agent.agent_ref()
            ),
            _ => format!(
                "A regular agent `{}` had lifecycle event `{kind}` in this session.",
                agent.agent_ref()
            ),
        };
        let source_attachment_id = crate::scheduler::runtime::workflow_prompt_source_attachment_id(
            &format!("metaagent-{kind}-{}", agent.id()),
        );
        let dispatches = self
            .owned
            .metaagent_owned_agent_event_prompt_dispatches_for_agent(
                session_id,
                kind,
                agent,
                &source_attachment_id,
                title,
                summary,
                serde_json::json!({
                    "agent": agent,
                    "kind": kind,
                }),
            );
        self.spawn_workflow_prompt_dispatches(dispatches);
        Ok(())
    }

    pub fn inject_metaagent_turn_completion_event(
        &self,
        session_id: &str,
        completed_agent_id: &str,
        completion: &crate::session::PromptCompletion,
    ) -> Result<(), DaemonError> {
        if self.owned.config_projection.snapshot().room_agent_tools
            && self
                .owned
                .durable_state_store
                .agent_turn_task(session_id, completed_agent_id, completion.completed.id())?
                .is_some_and(|t| {
                    t.state != crate::durable_state::agent_lifecycle::ExecutionState::Done
                })
        {
            return Ok(());
        }
        let completed_agent = self.owned.agent_store.get_agent(completed_agent_id)?;
        if completed_agent.is_metaagent() {
            return Ok(());
        }
        let prompt_preview = completion
            .completed
            .prompt()
            .chars()
            .take(240)
            .collect::<String>();
        let title = format!(
            "{} completed a turn",
            completed_agent
                .alias()
                .unwrap_or_else(|| completed_agent.agent_ref())
        );
        let summary = format!(
            "Agent {} completed prompt {}. User prompt preview: {}",
            completed_agent.agent_ref(),
            completion.completed.id(),
            if prompt_preview.trim().is_empty() {
                "<empty>"
            } else {
                prompt_preview.trim()
            }
        );
        let dispatches = self.owned.metaagent_owned_agent_event_prompt_dispatches(
            session_id,
            "agent.turn.completed",
            completed_agent_id,
            completion.completed.source_attachment_id(),
            title,
            summary,
            serde_json::json!({
                "completed_prompt_id": completion.completed.id(),
                "source_attachment_id": completion.completed.source_attachment_id(),
                "completed_agent_id": completed_agent.id(),
                "completed_agent_ref": completed_agent.agent_ref(),
                "completed_agent_alias": completed_agent.alias(),
                "started_next_prompt_id": completion.started_next.as_ref().map(|prompt| prompt.id()),
            }),
        );
        self.spawn_workflow_prompt_dispatches(dispatches);
        Ok(())
    }

    pub fn inject_metaagent_turn_failure_event(
        &self,
        session_id: &str,
        failed_agent_id: &str,
        failed_prompt: &crate::session::PromptQueueItem,
        provider_run_id: Option<&str>,
        message: &str,
    ) -> Result<(), DaemonError> {
        let failed_agent = self.owned.agent_store.get_agent(failed_agent_id)?;
        if failed_agent.is_metaagent() {
            return Ok(());
        }
        let prompt_preview = failed_prompt.prompt().chars().take(240).collect::<String>();
        let title = format!(
            "{} failed a turn",
            failed_agent
                .alias()
                .unwrap_or_else(|| failed_agent.agent_ref())
        );
        let summary = format!(
            "Agent {} failed prompt {}. Error: {}. User prompt preview: {}",
            failed_agent.agent_ref(),
            failed_prompt.id(),
            message.trim(),
            if prompt_preview.trim().is_empty() {
                "<empty>"
            } else {
                prompt_preview.trim()
            }
        );
        let dispatches = self.owned.metaagent_owned_agent_event_prompt_dispatches(
            session_id,
            "agent.turn.failed",
            failed_agent_id,
            failed_prompt.source_attachment_id(),
            title,
            summary,
            serde_json::json!({
                "failed_prompt_id": failed_prompt.id(),
                "source_attachment_id": failed_prompt.source_attachment_id(),
                "failed_agent_id": failed_agent.id(),
                "failed_agent_ref": failed_agent.agent_ref(),
                "failed_agent_alias": failed_agent.alias(),
                "provider_run_id": provider_run_id,
                "message": message,
            }),
        );
        self.spawn_workflow_prompt_dispatches(dispatches);
        Ok(())
    }

    pub async fn submit_metaagent_command_prompt(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
        source_attachment_id: &str,
        target_agent_id: &str,
        prompt_text: String,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.submit_metaagent_command_prompt_with_steering(
            session_id,
            metaagent,
            source_attachment_id,
            target_agent_id,
            prompt_text,
            true,
            false,
        )
        .await
    }

    pub async fn submit_metaagent_task_notification(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
        source_attachment_id: &str,
        prompt_text: String,
        allow_steer: bool,
        force_queue: bool,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.submit_metaagent_prompt_with_steering_and_hidden_context(
            session_id,
            metaagent,
            source_attachment_id,
            metaagent.id(),
            "<metaagent-event/>".to_string(),
            prompt_text,
            allow_steer,
            force_queue,
        )
        .await
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing submit_metaagent_command_prompt_with_steering operation signature and explicit context arguments"
    )]
    async fn submit_metaagent_command_prompt_with_steering(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
        source_attachment_id: &str,
        target_agent_id: &str,
        prompt_text: String,
        allow_steer: bool,
        force_queue: bool,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.submit_metaagent_prompt_with_steering_and_hidden_context(
            session_id,
            metaagent,
            source_attachment_id,
            target_agent_id,
            prompt_text,
            String::new(),
            allow_steer,
            force_queue,
        )
        .await
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing submit_metaagent_prompt_with_steering_and_hidden_context operation signature and explicit context arguments"
    )]
    async fn submit_metaagent_prompt_with_steering_and_hidden_context(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
        source_attachment_id: &str,
        target_agent_id: &str,
        visible_prompt_text: String,
        hidden_system_context: String,
        allow_steer: bool,
        force_queue: bool,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.authorize_current_external_command()?;
        let prompt_id = self.owned.session_store.reserve_prompt_id();
        let prompt = crate::session::PromptQueueItem::new(
            prompt_id.clone(),
            source_attachment_id,
            target_agent_id,
            visible_prompt_text,
            crate::session::PromptStatus::Queued,
        )
        .with_hidden_system_context(hidden_system_context);
        self.owned
            .ensure_metaagent_prompt_target_not_workflow_busy(session_id, target_agent_id)?;
        let obligation =
            self.register_room_dispatch_obligation(metaagent, "message", Some(target_agent_id))?;
        if allow_steer {
            if let Some(dispatches) = self
                .owned
                .steer_active_metaagent_prompt(session_id, &prompt)?
            {
                self.persist_metaagent_prompt_submission(
                    session_id,
                    metaagent,
                    target_agent_id,
                    &prompt_id,
                    "steered",
                    None,
                );
                self.finish_room_dispatch(obligation.as_deref(), Some(&prompt_id), || {
                    self.spawn_workflow_prompt_dispatches(dispatches);
                })?;
                return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "status": "steered",
                        "prompt_id": prompt_id,
                        "target_agent_id": target_agent_id,
                    }),
                });
            }
        }
        // Account refusal is definite before submission can reserve or enqueue
        // anything. Later submission failures may already have admitted work.
        crate::runtime::room_dispatch_registration::reject_if_failed(
            &self.owned.durable_state_store,
            obligation.as_deref(),
            self.owned
                .agent_store
                .get_agent(target_agent_id)
                .and_then(|target| {
                    if target.remote_execution().is_some() {
                        return Ok(());
                    }
                    self.owned
                        .require_agent_account_authenticated(&target, None, "submit prompt")
                }),
        )?;
        let mut submission = self
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.to_string(),
                prompt,
                force_queue,
                refresh_projection: true,
            })
            .await
            .map_err(|error| {
                crate::runtime::room_dispatch_registration::dispatch_error(
                    obligation.as_deref(),
                    None,
                    Some(&prompt_id),
                    error,
                )
            })?;
        if let (crate::session::PromptSubmissionOutcome::Started { prompt }, Some(dispatch)) =
            (&submission.outcome, submission.dispatch.as_ref())
        {
            self.start_active_turn_with_trace_id(
                &dispatch.session_id,
                &dispatch.agent_id,
                prompt.id(),
                &dispatch.provider_run_id,
                "metaagent-command",
            );
        }
        let audit_status = match &submission.outcome {
            crate::session::PromptSubmissionOutcome::Started { .. } => "submitted",
            crate::session::PromptSubmissionOutcome::Queued { .. } => "queued",
        };
        let audit_provider_run_id = submission
            .dispatch
            .as_ref()
            .map(|dispatch| dispatch.provider_run_id.clone());
        self.persist_metaagent_prompt_submission(
            session_id,
            metaagent,
            target_agent_id,
            &prompt_id,
            audit_status,
            audit_provider_run_id.as_deref(),
        );
        let agent_activity = self.agent_activity_for_session(&submission.session);
        self.finish_room_dispatch(obligation.as_deref(), Some(&prompt_id), || {
            if let Some(dispatch) = submission.dispatch.take() {
                self.spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
            }
            if let Some(dispatch) = submission.remote_dispatch.take() {
                self.spawn_remote_prompt_dispatch(dispatch);
            }
        })?;
        Ok(crate::transport::runtime_tools::RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({
                "status": audit_status,
                "prompt_id": prompt_id,
                "outcome": summarize_metaagent_command_prompt_outcome(&submission.outcome),
                "target_agent_id": target_agent_id,
                "provider_run_id": audit_provider_run_id,
                "target_activity": agent_activity.get(target_agent_id).map(|state| serde_json::json!({
                    "status": state.status,
                    "prompt_status": state.prompt_status,
                    "busy": state.busy,
                })),
            }),
        })
    }

    fn persist_metaagent_prompt_submission(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
        target_agent_id: &str,
        prompt_id: &str,
        status: &str,
        provider_run_id: Option<&str>,
    ) {
        let timestamp_ms = crate::session::unix_epoch_ms();
        let correlation_id = format!("metaagent:{}:prompt:{prompt_id}", metaagent.id());
        if let Err(error) = self.owned.durable_state_store.append_event(
            "metaagent.prompt.submitted",
            Some(prompt_id.to_string()),
            serde_json::json!({
                "session_id": session_id,
                "user_id": metaagent.owner_user_id(),
                "metaagent_id": metaagent.id(),
                "target_agent_id": target_agent_id,
                "prompt_id": prompt_id,
                "provider_run_id": provider_run_id,
                "status": status,
                "causation_id": prompt_id,
                "correlation_id": correlation_id,
                "timestamp_ms": timestamp_ms,
            }),
        ) {
            crate::logging::warn_with_fields(
                "metaagent.audit",
                "failed to persist metaagent prompt submission audit",
                serde_json::json!({
                    "session_id": session_id,
                    "metaagent_id": metaagent.id(),
                    "target_agent_id": target_agent_id,
                    "prompt_id": prompt_id,
                    "error": error.to_string(),
                }),
            );
        }
    }
}

fn summarize_metaagent_command_prompt_outcome(
    outcome: &crate::session::PromptSubmissionOutcome,
) -> serde_json::Value {
    match outcome {
        crate::session::PromptSubmissionOutcome::Started { prompt } => serde_json::json!({
            "kind": "started",
            "prompt": summarize_metaagent_command_prompt(prompt),
        }),
        crate::session::PromptSubmissionOutcome::Queued { prompt } => serde_json::json!({
            "kind": "queued",
            "prompt": summarize_metaagent_command_prompt(prompt),
        }),
    }
}

fn summarize_metaagent_command_prompt(
    prompt: &crate::session::PromptQueueItem,
) -> serde_json::Value {
    let mut summary = serde_json::json!({
        "id": prompt.id(),
        "target_agent_id": prompt.target_agent_id(),
        "status": prompt.status(),
        "workflow_run_id": prompt.workflow_run_id(),
        "workflow_node_run_id": prompt.workflow_node_run_id(),
    });
    if let Some(reason) = prompt.launch_wait() {
        summary["launch_wait"] = serde_json::Value::String(reason.to_string());
    }
    summary
}

impl KernelRuntimeOwnedState {
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing metaagent_owned_agent_event_prompt_dispatches operation signature and explicit context arguments"
    )]
    pub fn metaagent_owned_agent_event_prompt_dispatches(
        &self,
        session_id: &str,
        kind: &str,
        source_agent_id: &str,
        source_attachment_id: &str,
        title: impl Into<String>,
        summary: impl Into<String>,
        detail: serde_json::Value,
    ) -> WorkflowPromptDispatches {
        let Ok(source_agent) = self.agent_store.get_agent(source_agent_id) else {
            return WorkflowPromptDispatches::default();
        };
        self.metaagent_owned_agent_event_prompt_dispatches_for_agent(
            session_id,
            kind,
            &source_agent,
            source_attachment_id,
            title,
            summary,
            detail,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing metaagent_owned_agent_event_prompt_dispatches_for_agent operation signature and explicit context arguments"
    )]
    pub fn metaagent_owned_agent_event_prompt_dispatches_for_agent(
        &self,
        session_id: &str,
        kind: &str,
        source_agent: &crate::agent::AgentInstance,
        source_attachment_id: &str,
        title: impl Into<String>,
        summary: impl Into<String>,
        detail: serde_json::Value,
    ) -> WorkflowPromptDispatches {
        if source_agent.is_metaagent() {
            return WorkflowPromptDispatches::default();
        }
        let Some(metaagent) = self
            .agent_store
            .get_session_agents(session_id)
            .into_iter()
            .find(|agent| {
                agent.is_metaagent() && agent.owner_user_id() == source_agent.owner_user_id()
            })
        else {
            return WorkflowPromptDispatches::default();
        };
        self.metaagent_event_prompt_for_metaagent(
            session_id,
            &metaagent,
            kind,
            Some(source_agent.id()),
            source_attachment_id,
            title,
            summary,
            detail,
            source_agent.agent_ref().to_string(),
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing metaagent_workflow_event_prompt_dispatches operation signature and explicit context arguments"
    )]
    pub fn metaagent_workflow_event_prompt_dispatches(
        &self,
        session_id: &str,
        kind: &str,
        source_agent_id: Option<&str>,
        source_attachment_id: &str,
        title: impl Into<String>,
        summary: impl Into<String>,
        detail: serde_json::Value,
    ) -> WorkflowPromptDispatches {
        let title = title.into();
        let summary = summary.into();
        let source = source_agent_id
            .and_then(|agent_id| self.agent_store.get_agent(agent_id).ok())
            .map(|agent| agent.agent_ref().to_string())
            .unwrap_or_else(|| "workflow".to_string());
        let mut dispatches = WorkflowPromptDispatches::default();
        for metaagent in self
            .agent_store
            .get_session_agents(session_id)
            .into_iter()
            .filter(|agent| agent.is_metaagent())
            .filter(|agent| {
                self.metaagent_events
                    .has_optional_subscription(agent.id(), kind)
            })
        {
            dispatches.extend(self.metaagent_event_prompt_for_metaagent(
                session_id,
                &metaagent,
                kind,
                source_agent_id,
                source_attachment_id,
                title.clone(),
                summary.clone(),
                detail.clone(),
                source.clone(),
            ));
        }
        dispatches
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing metaagent_event_prompt_for_metaagent operation signature and explicit context arguments"
    )]
    pub fn metaagent_event_prompt_for_metaagent(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
        kind: &str,
        source_agent_id: Option<&str>,
        source_attachment_id: &str,
        title: impl Into<String>,
        summary: impl Into<String>,
        detail: serde_json::Value,
        source: String,
    ) -> WorkflowPromptDispatches {
        let title = title.into();
        let summary = summary.into();
        let prompt_id = self.session_store.reserve_prompt_id();
        let record =
            self.metaagent_events
                .record(crate::runtime::metaagent_event::NewMetaagentEvent {
                    session_id: session_id.to_string(),
                    metaagent_id: metaagent.id().to_string(),
                    owner_user_id: metaagent.owner_user_id().to_string(),
                    kind: kind.to_string(),
                    source_agent_id: source_agent_id.map(str::to_string),
                    title: title.clone(),
                    summary: summary.clone(),
                    detail,
                    injected_prompt_id: Some(prompt_id.clone()),
                });
        self.persist_metaagent_event_record("metaagent.event.recorded", &record);
        let assembly = crate::scheduler::prompt_injection::render_metaagent_event_prompt_assembly(
            crate::scheduler::prompt_injection::MetaagentEventPromptContext {
                event_id: record.event_id.clone(),
                event_kind: record.kind.clone(),
                source,
                title,
                body: summary,
            },
        );
        let prompt = crate::session::PromptQueueItem::new(
            prompt_id,
            source_attachment_id,
            metaagent.id(),
            assembly.visible_user_prompt,
            crate::session::PromptStatus::Queued,
        )
        .with_hidden_system_context(assembly.hidden_system_context);
        self.submit_metaagent_event_prompt(session_id, &record.event_id, prompt)
            .unwrap_or_default()
    }

    fn submit_metaagent_event_prompt(
        &self,
        session_id: &str,
        event_id: &str,
        prompt: crate::session::PromptQueueItem,
    ) -> Result<WorkflowPromptDispatches, DaemonError> {
        let paused = self
            .session_store
            .get_session(session_id)?
            .metaagent_task(prompt.target_agent_id())
            .is_some_and(|task| task.status() == crate::session::MetaagentTaskStatus::Paused);
        if !paused {
            if let Some(dispatches) = self.steer_active_metaagent_prompt(session_id, &prompt)? {
                self.update_metaagent_event_prompt_delivery(
                    event_id,
                    crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Steered,
                    None,
                );
                return Ok(dispatches);
            }
        }
        // A limit or profile that changed since the metaagent's last turn applies from this turn
        // on. This delivery cannot launch a run, so an idle local agent without a live run (e.g.
        // after a stale run was retired at turn end) or with a run off its limit / marked stale
        // leaves the event to queue promotion, which launches or replaces the run as for any
        // queued prompt.
        let session = self.session_store.get_session(session_id)?;
        let needs_local_launch = self
            .agent_store
            .get_agent(prompt.target_agent_id())
            .is_ok_and(|agent| agent.remote_execution().is_none())
            && self
                .provider_store
                .get_run_for_agent(session_id, prompt.target_agent_id())
                .is_none()
            && self.provider_store.list_runs().iter().any(|run| {
                run.session_id() == session_id
                    && run.agent_instance_id() == Some(prompt.target_agent_id())
            });
        let turn_was_active = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, prompt.target_agent_id())
            .is_some();
        let mut promote = !paused
            && !turn_was_active
            && (needs_local_launch
                || self
                    .local_run_off_limit(session_id, prompt.target_agent_id())?
                    .is_some()
                || self.local_run_settings_stale_for_next_turn(
                    session_id,
                    prompt.target_agent_id(),
                )?);
        let mut prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.to_string(),
            prompt,
            force_queue: paused || promote,
            refresh_projection: true,
        };
        let mut local_submission = self.submit_local_prepared_prompt(&prepared)?;
        if local_submission.is_none() && turn_was_active && !prepared.force_queue {
            // The turn seen above ended since and its run is gone. Nothing was admitted, so the
            // event goes to the queue once, whose promotion launches a fresh run.
            promote = self
                .agent_store
                .get_agent(prepared.prompt.target_agent_id())?
                .remote_execution()
                .is_none();
            if promote {
                prepared.force_queue = true;
                local_submission = self.submit_local_prepared_prompt(&prepared)?;
            }
        }
        let mut submission = match local_submission {
            Some(submission) => submission,
            None => match self.submit_remote_prepared_prompt(&prepared)? {
                Some(submission) => submission,
                None => {
                    self.update_metaagent_event_prompt_delivery(
                        event_id,
                        crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Failed,
                        Some("no local or remote prompt route available".to_string()),
                    );
                    return Ok(WorkflowPromptDispatches::default());
                }
            },
        };
        let mut dispatches = WorkflowPromptDispatches::default();
        if let (crate::session::PromptSubmissionOutcome::Started { prompt }, Some(dispatch)) =
            (&submission.outcome, submission.dispatch.as_ref())
        {
            let activity_mutation = self.begin_managed_activity_mutation();
            self.active_turns.start(
                crate::app::ActiveTurnState::new(
                    dispatch.session_id.clone(),
                    dispatch.agent_id.clone(),
                    prompt.id().to_string(),
                    dispatch.provider_run_id.clone(),
                )
                .with_prompt_metadata(prompt)
                .with_trace_id("metaagent-event"),
            );
            activity_mutation.record();
        }
        let delivery_status = match &submission.outcome {
            crate::session::PromptSubmissionOutcome::Started { .. } => {
                crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Submitted
            }
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Queued
            }
        };
        self.update_metaagent_event_prompt_delivery(event_id, delivery_status, None);
        if let Some(dispatch) = submission.dispatch.take() {
            dispatches.local.push(dispatch);
        }
        if let Some(dispatch) = submission.remote_dispatch.take() {
            dispatches.remote.push(dispatch);
        }
        if promote {
            dispatches.project_queue_promotions.push((
                session_id.to_string(),
                prepared.prompt.target_agent_id().to_string(),
            ));
        }
        if matches!(
            submission.outcome,
            crate::session::PromptSubmissionOutcome::Queued { .. }
        ) {
            if let Some(run) = self
                .provider_store
                .get_run_for_agent(&prepared.session_id, prepared.prompt.target_agent_id())
            {
                if run.state() == crate::provider::ProviderRunState::Starting {
                    dispatches.starting_provider_runs.push(run.id().to_string());
                }
            }
        }
        Ok(dispatches)
    }

    pub fn update_metaagent_event_prompt_delivery(
        &self,
        event_id: &str,
        status: crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus,
        error: Option<String>,
    ) {
        if let Some(record) = self
            .metaagent_events
            .update_prompt_delivery_status(event_id, status, error)
        {
            self.persist_metaagent_event_record("metaagent.event.delivery_updated", &record);
        }
    }

    pub fn update_metaagent_event_prompt_delivery_for_prompt(
        &self,
        prompt_id: &str,
        status: crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus,
        error: Option<String>,
    ) {
        if let Some(record) = self
            .metaagent_events
            .update_prompt_delivery_status_for_prompt(prompt_id, status, error)
        {
            self.persist_metaagent_event_record("metaagent.event.delivery_updated", &record);
        }
    }

    /// The same update, or why its record could not be written: a retry writes it again.
    pub fn write_metaagent_event_prompt_delivery_for_prompt(
        &self,
        prompt_id: &str,
        status: crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus,
        error: Option<String>,
    ) -> Result<(), DaemonError> {
        let Some(record) = self
            .metaagent_events
            .update_prompt_delivery_status_for_prompt(prompt_id, status, error)
        else {
            return Ok(());
        };
        self.append_metaagent_event_record("metaagent.event.delivery_updated", &record)
    }

    pub fn retry_pending_metaagent_event_prompts_for_provider_run(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<WorkflowPromptDispatches, DaemonError> {
        let Some(metaagent_id) = run.agent_instance_id() else {
            return Ok(WorkflowPromptDispatches::default());
        };
        let metaagent = self.agent_store.get_agent(metaagent_id)?;
        if !metaagent.is_metaagent() || metaagent.session_id() != run.session_id() {
            return Ok(WorkflowPromptDispatches::default());
        }
        if run.state() != crate::provider::ProviderRunState::Running {
            return Ok(WorkflowPromptDispatches::default());
        }
        let mut records = self
            .metaagent_events
            .list(metaagent.id(), None, Some("failed"), 100);
        records.extend(
            self.metaagent_events
                .list(metaagent.id(), None, Some("recorded"), 100),
        );
        records.retain(|record| record.session_id == run.session_id());
        records.sort_by_key(|record| record.sequence);
        records.dedup_by(|left, right| left.event_id == right.event_id);

        let mut dispatches = WorkflowPromptDispatches::default();
        for record in records {
            let prompt_id = self.session_store.reserve_prompt_id();
            if let Some(retry_record) = self
                .metaagent_events
                .prepare_prompt_delivery_retry(&record.event_id, prompt_id.clone())
            {
                self.persist_metaagent_event_record(
                    "metaagent.event.delivery_retry_prepared",
                    &retry_record,
                );
            }
            let source = record
                .source_agent_id
                .as_deref()
                .and_then(|agent_id| self.agent_store.get_agent(agent_id).ok())
                .map(|agent| agent.agent_ref().to_string())
                .unwrap_or_else(|| "runtime".to_string());
            let assembly =
                crate::scheduler::prompt_injection::render_metaagent_event_prompt_assembly(
                    crate::scheduler::prompt_injection::MetaagentEventPromptContext {
                        event_id: record.event_id.clone(),
                        event_kind: record.kind.clone(),
                        source,
                        title: record.title.clone(),
                        body: record.summary.clone(),
                    },
                );
            let source_attachment_id =
                crate::scheduler::runtime::workflow_prompt_source_attachment_id(&format!(
                    "metaagent-event-retry-{}",
                    record.event_id
                ));
            let prompt = crate::session::PromptQueueItem::new(
                prompt_id,
                &source_attachment_id,
                metaagent.id(),
                assembly.visible_user_prompt,
                crate::session::PromptStatus::Queued,
            )
            .with_hidden_system_context(assembly.hidden_system_context);
            dispatches.extend(self.submit_metaagent_event_prompt(
                run.session_id(),
                &record.event_id,
                prompt,
            )?);
        }
        Ok(dispatches)
    }

    fn persist_metaagent_event_record(
        &self,
        kind: &'static str,
        record: &crate::runtime::metaagent_event::MetaagentEventRecord,
    ) {
        if let Err(error) = self.append_metaagent_event_record(kind, record) {
            crate::logging::warn_with_fields(
                "metaagent.event",
                "failed to persist metaagent event record",
                serde_json::json!({
                    "kind": kind,
                    "event_id": &record.event_id,
                    "metaagent_id": &record.metaagent_id,
                    "error": error.to_string(),
                }),
            );
        }
    }

    fn append_metaagent_event_record(
        &self,
        kind: &'static str,
        record: &crate::runtime::metaagent_event::MetaagentEventRecord,
    ) -> Result<(), DaemonError> {
        self.durable_state_store
            .append_event(
                kind,
                Some(record.event_id.clone()),
                serde_json::json!({
                    "record": record,
                }),
            )
            .map(|_| ())
    }

    pub fn steer_active_metaagent_prompt(
        &self,
        session_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<Option<WorkflowPromptDispatches>, DaemonError> {
        let target_agent_id = prompt.target_agent_id().to_string();
        let target_agent = self.agent_store.get_agent(&target_agent_id)?;
        if target_agent.remote_execution().is_some() {
            return Ok(None);
        }
        let session = self.session_store.get_session(session_id)?;
        let Some(active_prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &target_agent_id)
        else {
            return Ok(None);
        };
        let Some(provider_run) = self
            .provider_store
            .get_run_for_agent(session_id, &target_agent_id)
        else {
            return Ok(None);
        };
        if provider_run.state() != crate::provider::ProviderRunState::Running {
            return Ok(None);
        }
        let mut dispatches = WorkflowPromptDispatches::default();
        dispatches.local.push(crate::app::KernelPromptDispatch {
            session_id: session_id.to_string(),
            provider_run_id: provider_run.id().to_string(),
            agent_id: target_agent_id,
            prompt_id: prompt.id().to_string(),
            target_active_prompt_id: Some(active_prompt.id().to_string()),
            source_attachment_id: prompt.source_attachment_id().to_string(),
            prompt: prompt.prompt().to_string(),
            hidden_system_context: prompt.hidden_system_context().to_string(),
            attachments: prompt.attachments().to_vec(),
            prompt_origin: prompt.prompt_origin(),
            external_provider: prompt.external_provider().map(str::to_string),
            external_provider_session_id: prompt.external_provider_session_id().map(str::to_string),
            external_provider_turn_id: prompt.external_provider_turn_id().map(str::to_string),
            steering: true,
        });
        Ok(Some(dispatches))
    }

    /// Shows a steer sent by `spawn_prompt_dispatch` in the turn it joined. One the turn refused
    /// is shown as the turn it starts instead.
    pub fn record_spawned_steer(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<(), DaemonError> {
        let Some(turn) = dispatch.target_active_prompt_id.as_deref() else {
            return Ok(());
        };
        self.append_steering_prompt_history(
            &dispatch.session_id,
            &dispatch.provider_run_id,
            turn,
            &dispatch.source_attachment_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
            &dispatch.prompt,
            &dispatch.attachments,
            dispatch.prompt_origin,
        )
        .map(drop)
    }

    fn ensure_metaagent_prompt_target_not_workflow_busy(
        &self,
        session_id: &str,
        target_agent_id: &str,
    ) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let (active_prompt, queued_prompts) = self
            .prompt_state_owner
            .state_parts(&session, target_agent_id);
        if let Some(active_prompt) = active_prompt {
            if let Some(workflow_run_id) = active_prompt.workflow_run_id() {
                return Err(DaemonError::LocalTransport {
                    operation: "metaagent prompt workflow worker",
                    message: format!(
                        "agent `{target_agent_id}` is currently executing workflow run `{workflow_run_id}`; normal metaagent prompts cannot steer an active workflow turn. Use `workflow get-run {workflow_run_id}` and wait for the workflow turn to finish, or cancel the workflow only if the task is intentionally being aborted."
                    ),
                });
            }
        }
        if let Some(queued_workflow_prompt) = queued_prompts
            .iter()
            .find(|queued| queued.workflow_run_id().is_some())
        {
            let workflow_run_id = queued_workflow_prompt
                .workflow_run_id()
                .expect("queued prompt was filtered by workflow_run_id");
            return Err(DaemonError::LocalTransport {
                operation: "metaagent prompt workflow worker",
                message: format!(
                    "agent `{target_agent_id}` already has queued workflow run `{workflow_run_id}`; normal metaagent prompts cannot be queued behind or ahead of workflow work. Use `workflow get-run {workflow_run_id}` and wait for workflow progress instead."
                ),
            });
        }
        Ok(())
    }
}
