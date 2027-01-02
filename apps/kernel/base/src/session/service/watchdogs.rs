use super::*;

const PUBLICATION_WATCHDOG_STARTUP_GRACE_MS: u64 = 300_000;

impl SessionService {
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing create_workflow_watchdog operation signature and explicit context arguments"
    )]
    pub fn create_workflow_watchdog(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        endpoint_ref: &str,
        queue_ref: Option<&str>,
        interval_seconds: u64,
        invocation_prompt: String,
        policy: WorkflowWatchdogPolicy,
        max_wakeups: Option<Option<u64>>,
    ) -> Result<WorkflowWatchdogDefinition, DaemonError> {
        self.create_workflow_schedule(
            session_id,
            workflow_ref,
            endpoint_ref,
            queue_ref,
            WorkflowScheduleTrigger::interval(interval_seconds),
            invocation_prompt,
            policy,
            max_wakeups,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing create_workflow_schedule operation signature and explicit context arguments"
    )]
    pub fn create_workflow_schedule(
        &mut self,
        session_id: &str,
        workflow_ref: &str,
        endpoint_ref: &str,
        queue_ref: Option<&str>,
        trigger: WorkflowScheduleTrigger,
        invocation_prompt: String,
        overlap_policy: WorkflowScheduleOverlapPolicy,
        max_runs: Option<Option<u64>>,
    ) -> Result<WorkflowScheduleDefinition, DaemonError> {
        let workflow_id = self
            .resolve_workflow_ref(session_id, workflow_ref)?
            .id()
            .to_string();
        let endpoint_id = self
            .resolve_workflow_endpoint_ref(session_id, workflow_ref, endpoint_ref)?
            .id()
            .to_string();
        let queue_id = queue_ref
            .map(|queue_ref| {
                self.resolve_workflow_prompt_queue_ref(session_id, &workflow_id, queue_ref)
            })
            .transpose()?;
        trigger
            .validate()
            .map_err(|message| DaemonError::WorkflowLaunchRejected {
                session_id: session_id.to_string(),
                workflow_id: workflow_id.clone(),
                endpoint_id: endpoint_id.clone(),
                message,
            })?;
        let mut schedule = WorkflowScheduleDefinition::new_with_trigger(
            self.next_workflow_watchdog_id(),
            workflow_id,
            endpoint_id,
            trigger,
            invocation_prompt,
            overlap_policy,
            max_runs.unwrap_or(Some(crate::session::DEFAULT_WORKFLOW_SCHEDULE_MAX_RUNS)),
        );
        schedule.set_queue_id(queue_id);
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        Ok(session.add_workflow_watchdog(schedule))
    }

    /// Row 3317: notes who wrote the words of the Room's workflows that are not as they were `before`.
    pub fn note_who_wrote_workflow_words(
        &mut self,
        session_id: &str,
        before: &crate::session::WorkflowWords,
        guest: Option<&crate::session::TurnGuest>,
    ) -> bool {
        self.store
            .get_mut(session_id)
            .is_some_and(|session| session.note_who_wrote_workflow_words(before, guest))
    }

    /// Row 3317: a guest made this schedule, so the runs it starts are theirs.
    pub fn mark_schedule_made_by_a_guest(
        &mut self,
        session_id: &str,
        schedule_id: &str,
        guest: crate::session::TurnGuest,
    ) -> Result<WorkflowScheduleDefinition, DaemonError> {
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let schedule = session.workflow_watchdog_mut(schedule_id).ok_or_else(|| {
            DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: String::new(),
                reference: schedule_id.to_string(),
                message: "workflow watchdog was not found",
            }
        })?;
        schedule.set_guest(guest);
        Ok(schedule.clone())
    }

    pub fn list_workflow_watchdogs(
        &self,
        session_id: &str,
        workflow_ref: Option<&str>,
    ) -> Result<Vec<WorkflowWatchdogDefinition>, DaemonError> {
        let workflow_id = workflow_ref
            .map(|reference| self.resolve_workflow_ref(session_id, reference))
            .transpose()?
            .map(|workflow| workflow.id().to_string());
        let session = self.get_session(session_id)?;
        Ok(session
            .workflow_watchdogs()
            .iter()
            .filter(|watchdog| {
                workflow_id
                    .as_deref()
                    .is_none_or(|id| watchdog.workflow_id() == id)
            })
            .cloned()
            .collect())
    }

    pub fn list_workflow_schedules(
        &self,
        session_id: &str,
        workflow_ref: Option<&str>,
    ) -> Result<Vec<WorkflowScheduleDefinition>, DaemonError> {
        self.list_workflow_watchdogs(session_id, workflow_ref)
    }

    pub fn preview_workflow_schedule(
        &self,
        trigger: WorkflowScheduleTrigger,
        after_ms: Option<u64>,
        count: usize,
    ) -> Result<crate::local::WorkflowSchedulePreview, DaemonError> {
        trigger
            .validate()
            .map_err(|message| DaemonError::WorkflowLaunchRejected {
                session_id: String::new(),
                workflow_id: String::new(),
                endpoint_id: String::new(),
                message,
            })?;
        let next_run_at_ms = trigger
            .preview_run_times_after_ms(after_ms.unwrap_or_else(unix_epoch_ms), count)
            .map_err(|message| DaemonError::WorkflowLaunchRejected {
                session_id: String::new(),
                workflow_id: String::new(),
                endpoint_id: String::new(),
                message,
            })?;
        Ok(crate::local::WorkflowSchedulePreview {
            trigger,
            next_run_at_ms,
        })
    }

    pub fn resolve_workflow_watchdog_ref(
        &self,
        session_id: &str,
        watchdog_ref: &str,
    ) -> Result<WorkflowWatchdogDefinition, DaemonError> {
        let normalized_ref = watchdog_ref.trim().to_lowercase();
        let session = self.get_session(session_id)?;
        if let Some(watchdog) = session
            .workflow_watchdogs()
            .iter()
            .find(|watchdog| watchdog.id() == normalized_ref)
        {
            return Ok(watchdog.clone());
        }
        let matches = session
            .workflow_watchdogs()
            .iter()
            .filter(|watchdog| watchdog.id().starts_with(&normalized_ref))
            .cloned()
            .collect::<Vec<_>>();
        if matches.len() == 1 {
            return Ok(matches[0].clone());
        }
        Err(DaemonError::InvalidWorkflowGraphReference {
            session_id: session_id.to_string(),
            workflow_id: String::new(),
            reference: watchdog_ref.to_string(),
            message: "workflow watchdog was not found",
        })
    }

    pub fn set_workflow_watchdog_enabled(
        &mut self,
        session_id: &str,
        watchdog_ref: &str,
        enabled: bool,
    ) -> Result<WorkflowWatchdogDefinition, DaemonError> {
        let watchdog_id = self
            .resolve_workflow_watchdog_ref(session_id, watchdog_ref)?
            .id()
            .to_string();
        let now = unix_epoch_ms();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let watchdog = session.workflow_watchdog_mut(&watchdog_id).ok_or_else(|| {
            DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: String::new(),
                reference: watchdog_id.clone(),
                message: "workflow watchdog was not found",
            }
        })?;
        watchdog.set_enabled(enabled);
        watchdog.set_last_error(None);
        watchdog.set_last_status(Some(if enabled {
            "enabled".to_string()
        } else {
            "disabled".to_string()
        }));
        if enabled {
            watchdog
                .schedule_next_run_after_ms(now)
                .map_err(|message| DaemonError::WorkflowLaunchRejected {
                    session_id: session_id.to_string(),
                    workflow_id: watchdog.workflow_id().to_string(),
                    endpoint_id: watchdog.endpoint_id().to_string(),
                    message,
                })?;
        }
        Ok(watchdog.clone())
    }

    pub fn set_workflow_schedule_enabled(
        &mut self,
        session_id: &str,
        schedule_ref: &str,
        enabled: bool,
    ) -> Result<WorkflowScheduleDefinition, DaemonError> {
        self.set_workflow_watchdog_enabled(session_id, schedule_ref, enabled)
    }

    pub fn remove_workflow_watchdog(
        &mut self,
        session_id: &str,
        watchdog_ref: &str,
    ) -> Result<WorkflowWatchdogDefinition, DaemonError> {
        let watchdog_id = self
            .resolve_workflow_watchdog_ref(session_id, watchdog_ref)?
            .id()
            .to_string();
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        session
            .remove_workflow_watchdog(&watchdog_id)
            .ok_or_else(|| DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: String::new(),
                reference: watchdog_id.clone(),
                message: "workflow watchdog was not found",
            })
    }

    pub fn remove_workflow_schedule(
        &mut self,
        session_id: &str,
        schedule_ref: &str,
    ) -> Result<WorkflowScheduleDefinition, DaemonError> {
        self.remove_workflow_watchdog(session_id, schedule_ref)
    }

    pub fn collect_due_workflow_watchdog_invocations(
        &mut self,
        now_ms: u64,
    ) -> Result<Vec<WorkflowWatchdogTickPlan>, DaemonError> {
        Ok(self
            .collect_due_workflow_watchdog_invocations_with_changes(now_ms)?
            .plans)
    }

    pub fn collect_due_workflow_watchdog_invocations_with_changes(
        &mut self,
        now_ms: u64,
    ) -> Result<WorkflowWatchdogCollection, DaemonError> {
        self.collect_due_workflow_watchdogs(now_ms, false, None)
    }

    pub fn collect_due_workflow_watchdogs(
        &mut self,
        now_ms: u64,
        publication_runtime_prepared: bool,
        unlinked_owner: Option<&str>,
    ) -> Result<WorkflowWatchdogCollection, DaemonError> {
        let mut plans = Vec::new();
        let mut changed_session_ids = BTreeSet::new();
        let session_ids = self
            .store
            .non_ended_sessions()
            .filter(|session| Some(session.owner_user_id()) != unlinked_owner)
            .map(|s| s.id().to_string())
            .collect::<Vec<_>>();
        for session_id in session_ids {
            let session_changed = {
                let mut session_changed = false;
                let session = match self.store.get_mut(&session_id) {
                    Some(session) => session,
                    None => continue,
                };
                let busy_agent_ids = session
                    .workflow_runs()
                    .iter()
                    .filter(|run| !run.status().is_terminal())
                    .flat_map(|run| run.node_runs())
                    .filter(|node_run| {
                        matches!(
                            node_run.status(),
                            crate::session::WorkflowNodeRunStatus::Created
                                | crate::session::WorkflowNodeRunStatus::Ready
                                | crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim
                                | crate::session::WorkflowNodeRunStatus::Running
                        )
                    })
                    .map(|node_run| node_run.agent_id().to_string())
                    .collect::<BTreeSet<_>>();
                let watchdog_agent_busy = session
                    .workflow_watchdogs()
                    .iter()
                    .filter_map(|watchdog| {
                        let workflow = session.workflow(watchdog.workflow_id())?;
                        let endpoint = workflow.endpoint(watchdog.endpoint_id())?;
                        let entry_agent_id = workflow.node(endpoint.entry_node_id())?.agent_id();
                        let prompt_busy = session.active_prompt_for_agent(entry_agent_id).is_some()
                            || session
                                .queued_prompts_for_agent(entry_agent_id)
                                .is_some_and(|prompts| !prompts.is_empty());
                        Some((
                            watchdog.id().to_string(),
                            prompt_busy || busy_agent_ids.contains(entry_agent_id),
                        ))
                    })
                    .collect::<BTreeMap<_, _>>();
                let session_hidden = session.is_hidden();
                let session_created_at_ms = session.created_at_ms();
                let completed_statuses = session
                    .workflow_runs()
                    .iter()
                    .map(|run| (run.id().to_string(), run.status()))
                    .collect::<BTreeMap<_, _>>();
                let queued_watchdog_ids = session
                    .workflow_queued_prompts()
                    .iter()
                    .filter_map(|prompt| prompt.watchdog_id().map(str::to_string))
                    .collect::<BTreeSet<_>>();
                for watchdog in session.workflow_watchdogs_mut().iter_mut() {
                    let entry_agent_busy = watchdog_agent_busy
                        .get(watchdog.id())
                        .copied()
                        .unwrap_or(true);
                    if let Some(run_status) = watchdog
                        .last_workflow_run_id()
                        .and_then(|run_id| completed_statuses.get(run_id).copied())
                    {
                        if matches!(
                            run_status,
                            WorkflowRunStatus::Completed
                                | WorkflowRunStatus::Failed
                                | WorkflowRunStatus::Stopped
                        ) {
                            let status = match run_status {
                                WorkflowRunStatus::Completed => "last_run_completed",
                                WorkflowRunStatus::Failed => "last_run_failed",
                                WorkflowRunStatus::Stopped => "last_run_stopped",
                                _ => "last_run_finished",
                            };
                            if watchdog.last_status() != Some(status) {
                                watchdog.set_last_status(Some(status.to_string()));
                                session_changed = true;
                            }
                        }
                    }
                    if !watchdog.enabled() {
                        continue;
                    }
                    if watchdog
                        .max_wakeups()
                        .is_some_and(|limit| watchdog.wakeups_executed() >= limit)
                    {
                        watchdog.set_enabled(false);
                        watchdog.set_pending_run(false);
                        watchdog.set_last_status(Some("completed_budget".to_string()));
                        session_changed = true;
                        continue;
                    }
                    let scheduled_for_ms = watchdog.next_run_at_ms();
                    let should_run_pending = watchdog.pending_run() && !entry_agent_busy;
                    let due_now = now_ms >= watchdog.next_run_at_ms();
                    if should_run_pending {
                        watchdog.set_pending_run(false);
                        watchdog.set_last_status(Some("invoking_pending".to_string()));
                        session_changed = true;
                        plans.push(WorkflowWatchdogTickPlan {
                            scheduled_for_ms,
                            watchdog_id: watchdog.id().to_string(),
                            session_id: session_id.clone(),
                            workflow_id: watchdog.workflow_id().to_string(),
                            endpoint_id: watchdog.endpoint_id().to_string(),
                            queue_id: watchdog.queue_id().map(str::to_string),
                            invocation_prompt: watchdog.invocation_prompt().to_string(),
                            enqueue_prompt: !queued_watchdog_ids.contains(watchdog.id()),
                            enqueue_only: false,
                        });
                        continue;
                    }
                    if !due_now {
                        continue;
                    }
                    if session_hidden
                        && !publication_runtime_prepared
                        && watchdog.wakeups_executed() == 0
                        && now_ms
                            < session_created_at_ms
                                .saturating_add(PUBLICATION_WATCHDOG_STARTUP_GRACE_MS)
                    {
                        watchdog.set_last_status(Some("warming_up".to_string()));
                        watchdog.set_next_run_at_ms(
                            session_created_at_ms
                                .saturating_add(PUBLICATION_WATCHDOG_STARTUP_GRACE_MS),
                        );
                        session_changed = true;
                        continue;
                    }
                    let next_run =
                        watchdog
                            .trigger()
                            .next_run_after_ms(now_ms)
                            .map_err(|message| DaemonError::WorkflowLaunchRejected {
                                session_id: session_id.clone(),
                                workflow_id: watchdog.workflow_id().to_string(),
                                endpoint_id: watchdog.endpoint_id().to_string(),
                                message,
                            })?;
                    if entry_agent_busy {
                        match watchdog.policy() {
                            WorkflowWatchdogPolicy::Skip => {
                                watchdog.set_last_status(Some("skipped_running".to_string()));
                                watchdog.set_next_run_at_ms(next_run);
                                session_changed = true;
                            }
                            WorkflowWatchdogPolicy::Queue => {
                                // A rejected admission can leave the pending intent
                                // without a queue item. Retry the actual missing item.
                                if !queued_watchdog_ids.contains(watchdog.id()) {
                                    // MP-08/MP-10/MP-11: admission belongs to the
                                    // runtime transaction, including owner provenance.
                                    plans.push(WorkflowWatchdogTickPlan {
                                        scheduled_for_ms,
                                        watchdog_id: watchdog.id().to_string(),
                                        session_id: session_id.clone(),
                                        workflow_id: watchdog.workflow_id().to_string(),
                                        endpoint_id: watchdog.endpoint_id().to_string(),
                                        queue_id: watchdog.queue_id().map(str::to_string),
                                        invocation_prompt: watchdog.invocation_prompt().to_string(),
                                        enqueue_prompt: true,
                                        enqueue_only: true,
                                    });
                                }
                                watchdog.set_pending_run(true);
                                watchdog.set_last_status(Some("queued_running".to_string()));
                                watchdog.set_next_run_at_ms(next_run);
                                session_changed = true;
                            }
                        }
                        continue;
                    }
                    watchdog.set_last_status(Some("invoking".to_string()));
                    watchdog.set_next_run_at_ms(next_run);
                    session_changed = true;
                    plans.push(WorkflowWatchdogTickPlan {
                        scheduled_for_ms,
                        watchdog_id: watchdog.id().to_string(),
                        session_id: session_id.clone(),
                        workflow_id: watchdog.workflow_id().to_string(),
                        endpoint_id: watchdog.endpoint_id().to_string(),
                        queue_id: watchdog.queue_id().map(str::to_string),
                        invocation_prompt: watchdog.invocation_prompt().to_string(),
                        enqueue_prompt: !queued_watchdog_ids.contains(watchdog.id()),
                        enqueue_only: false,
                    });
                }
                session_changed
            };
            if session_changed {
                changed_session_ids.insert(session_id);
            }
        }
        Ok(WorkflowWatchdogCollection {
            plans,
            changed_session_ids,
        })
    }

    pub fn mark_workflow_watchdog_invoked(
        &mut self,
        session_id: &str,
        watchdog_id: &str,
        workflow_run_id: &str,
    ) -> Result<WorkflowWatchdogDefinition, DaemonError> {
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let watchdog = session.workflow_watchdog_mut(watchdog_id).ok_or_else(|| {
            DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: String::new(),
                reference: watchdog_id.to_string(),
                message: "workflow watchdog was not found",
            }
        })?;
        watchdog.set_last_run_at_ms(Some(unix_epoch_ms()));
        watchdog.set_wakeups_executed(watchdog.wakeups_executed().saturating_add(1));
        watchdog.set_pending_run(false);
        if watchdog
            .max_wakeups()
            .is_some_and(|limit| watchdog.wakeups_executed() >= limit)
        {
            watchdog.set_enabled(false);
            watchdog.set_pending_run(false);
            watchdog.set_last_status(Some("completed_budget".to_string()));
        } else {
            watchdog.set_last_status(Some("started".to_string()));
        }
        watchdog.set_last_error(None);
        watchdog.set_last_workflow_run_id(Some(workflow_run_id.to_string()));
        Ok(watchdog.clone())
    }

    pub fn mark_workflow_watchdog_queued(
        &mut self,
        session_id: &str,
        watchdog_id: &str,
    ) -> Result<WorkflowWatchdogDefinition, DaemonError> {
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let watchdog = session.workflow_watchdog_mut(watchdog_id).ok_or_else(|| {
            DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: String::new(),
                reference: watchdog_id.to_string(),
                message: "workflow watchdog was not found",
            }
        })?;
        watchdog.set_pending_run(true);
        watchdog.set_last_status(Some("queued_running".to_string()));
        watchdog.set_last_error(None);
        Ok(watchdog.clone())
    }

    pub fn mark_workflow_watchdog_pending_started(
        &mut self,
        session_id: &str,
        watchdog_id: &str,
    ) -> Result<WorkflowWatchdogDefinition, DaemonError> {
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let watchdog = session.workflow_watchdog_mut(watchdog_id).ok_or_else(|| {
            DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: String::new(),
                reference: watchdog_id.to_string(),
                message: "workflow watchdog was not found",
            }
        })?;
        watchdog.set_pending_run(false);
        watchdog.set_last_status(Some("invoking_pending".to_string()));
        Ok(watchdog.clone())
    }

    pub fn prepare_workflow_watchdog_queued_start(
        &mut self,
        session_id: &str,
        watchdog_id: &str,
    ) -> Result<bool, DaemonError> {
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let watchdog = session.workflow_watchdog_mut(watchdog_id).ok_or_else(|| {
            DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: String::new(),
                reference: watchdog_id.to_string(),
                message: "workflow watchdog was not found",
            }
        })?;
        if !watchdog.enabled()
            || watchdog
                .max_wakeups()
                .is_some_and(|limit| watchdog.wakeups_executed() >= limit)
        {
            watchdog.set_enabled(false);
            watchdog.set_pending_run(false);
            watchdog.set_last_status(Some("completed_budget".to_string()));
            return Ok(false);
        }
        watchdog.set_pending_run(false);
        watchdog.set_last_status(Some("invoking_pending".to_string()));
        Ok(true)
    }

    pub fn mark_workflow_watchdog_failed(
        &mut self,
        session_id: &str,
        watchdog_id: &str,
        error: impl Into<String>,
    ) -> Result<WorkflowWatchdogDefinition, DaemonError> {
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let watchdog = session.workflow_watchdog_mut(watchdog_id).ok_or_else(|| {
            DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: String::new(),
                reference: watchdog_id.to_string(),
                message: "workflow watchdog was not found",
            }
        })?;
        watchdog.set_last_status(Some("invoke_failed".to_string()));
        watchdog.set_last_error(Some(error.into()));
        Ok(watchdog.clone())
    }

    pub fn mark_workflow_watchdog_failed_and_disable(
        &mut self,
        session_id: &str,
        watchdog_id: &str,
        error: impl Into<String>,
    ) -> Result<WorkflowWatchdogDefinition, DaemonError> {
        let watchdog = self.mark_workflow_watchdog_failed(session_id, watchdog_id, error)?;
        let session =
            self.store
                .get_mut(session_id)
                .ok_or_else(|| DaemonError::SessionNotFound {
                    session_id: session_id.to_string(),
                })?;
        let watchdog = session
            .workflow_watchdog_mut(watchdog.id())
            .ok_or_else(|| DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: String::new(),
                reference: watchdog_id.to_string(),
                message: "workflow watchdog was not found",
            })?;
        watchdog.set_enabled(false);
        watchdog.set_pending_run(false);
        let watchdog = watchdog.clone();
        session.remove_queued_workflow_prompts_for_watchdog(watchdog_id);
        Ok(watchdog)
    }

    pub fn workflow_watchdog_can_start(
        &self,
        session_id: &str,
        watchdog_id: &str,
    ) -> Result<bool, DaemonError> {
        let session = self
            .store
            .get(session_id)
            .ok_or_else(|| DaemonError::SessionNotFound {
                session_id: session_id.to_string(),
            })?;
        let watchdog = session.workflow_watchdog(watchdog_id).ok_or_else(|| {
            DaemonError::InvalidWorkflowGraphReference {
                session_id: session_id.to_string(),
                workflow_id: String::new(),
                reference: watchdog_id.to_string(),
                message: "workflow watchdog was not found",
            }
        })?;
        Ok(watchdog.enabled()
            && watchdog
                .max_wakeups()
                .is_none_or(|limit| watchdog.wakeups_executed() < limit))
    }
}
