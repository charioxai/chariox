//! Applies a decision only to the provider turn that raised it.
use super::*;
use crate::agent::{AgentInstance, CreateAgentRequest};
use crate::session::{PromptQueueItem, PromptStatus, RuntimeInteractionChoice};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    Resume,
    Cancel,
    StartFresh,
    EndCommand,
    KeepWaiting,
}

impl RecoveryAction {
    const COMMAND_CHOICES: [(Self, &'static str, &'static str); 2] = [
        (Self::EndCommand, "end_command", "End command"),
        (Self::KeepWaiting, "keep_waiting", "Keep waiting"),
    ];
    const CHOICES: [(Self, &'static str, &'static str); 3] = [
        (Self::Resume, "resume", "Resume"),
        (Self::Cancel, "cancel", "Cancel"),
        (Self::StartFresh, "start_fresh", "Start fresh from notes"),
    ];

    /// A workflow step is recovered only inside its run: a fresh agent would not carry the
    /// step's node binding or completion authority, so that choice is not offered for it. A
    /// visitor's agent stays in its place: a fresh one would run a stranger's text as the owner's.
    pub fn choices(same_agent_only: bool) -> Vec<RuntimeInteractionChoice> {
        Self::CHOICES
            .into_iter()
            .filter(|(action, _, _)| !(same_agent_only && *action == Self::StartFresh))
            .map(|(_, key, label)| RuntimeInteractionChoice::new(key, label, key, None))
            .collect()
    }

    /// For a command that stands still: only the command ends, never the turn, and only where its
    /// process is known.
    pub fn command_choices(can_end: bool) -> Vec<RuntimeInteractionChoice> {
        Self::COMMAND_CHOICES
            .into_iter()
            .filter(|(action, _, _)| can_end || *action != Self::EndCommand)
            .map(|(_, key, label)| RuntimeInteractionChoice::new(key, label, key, None))
            .collect()
    }

    pub fn from_choice(choice: &str) -> Option<Self> {
        Self::CHOICES
            .into_iter()
            .chain(Self::COMMAND_CHOICES)
            .find_map(|(action, key, _)| (key == choice).then_some(action))
    }
}

impl KernelRuntimeState {
    pub async fn apply_provider_stall_action(
        &self,
        notice: &StallNotice,
        action: RecoveryAction,
    ) -> Result<(), DaemonError> {
        self.apply_stall_action_at(notice, action, crate::session::unix_epoch_ms())
            .await
    }

    pub async fn apply_stall_action_at(
        &self,
        notice: &StallNotice,
        action: RecoveryAction,
        now: u64,
    ) -> Result<(), DaemonError> {
        if let Some(still) = &notice.still {
            return self.end_still_command(notice, still, action).await;
        }
        let room = self.stall_room(&notice.room)?;
        let activity = self.agent_activity_for_session_at(&room, None, now);
        if activity
            .get(&notice.agent)
            .and_then(|activity| stall_notice(&room, &notice.agent, activity, now))
            .as_ref()
            != Some(notice)
        {
            // A late answer must never stop a turn that made progress or a succeeding turn.
            return Ok(());
        }
        let agent = self.owned.agent_store.get_agent(&notice.agent)?;
        if agent.archived() {
            return Ok(());
        }
        let prompt = room
            .active_prompt_for_agent(agent.id())
            .expect("notice matched the running prompt")
            .clone();
        if action == RecoveryAction::Resume
            && self.turn_has_active_work(&room, agent.id(), notice.run.as_deref())
        {
            tracing::info!(
                room_id = %notice.room,
                agent_id = %agent.id(),
                prompt_id = %prompt.id(),
                "skipping stall Resume because the turn has active tool, process, or helper work"
            );
            return Ok(());
        }
        self.recover_stalled_turn(notice, &agent, &prompt, action)
            .await
    }

    /// Ends the command the decision named, as long as it is there. A moment in which it ran since
    /// the question changes nothing: the person or the agent above meant this command. The tool
    /// call returns with the command's end and the turn goes on.
    /// A command the last look no longer found has ended by itself; one that ended since that look
    /// is reported by the stop, which looks again.
    async fn end_still_command(
        &self,
        notice: &StallNotice,
        still: &StillCommand,
        action: RecoveryAction,
    ) -> Result<(), DaemonError> {
        if action == RecoveryAction::KeepWaiting {
            self.owned
                .silenced_still_commands
                .lock()
                .unwrap()
                .insert(SilencedStillCommand {
                    room: notice.room.clone(),
                    agent: notice.agent.clone(),
                    prompt: notice.prompt.clone(),
                    process_id: still.process_id.clone(),
                });
            if let Some(run) = notice.run.as_deref() {
                crate::runtime::process_resources::background::silence(run, &still.process_id);
            }
            return Ok(());
        }
        let Some(run) = notice
            .run
            .clone()
            .filter(|_| action == RecoveryAction::EndCommand && still.can_end)
        else {
            return Ok(());
        };
        let process_id = still.process_id.clone();
        let there = tokio::task::spawn_blocking(move || {
            crate::runtime::process_resources::lists_process(&run, &process_id)
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "end a standing command",
            message: error.to_string(),
        })?;
        if !there {
            return Ok(());
        }
        let agent = self.owned.agent_store.get_agent(&notice.agent)?;
        self.stop_session_processes(
            &notice.room,
            agent.owner_user_id(),
            crate::runtime::process_resources::ProcessControlTarget::Process {
                process_id: still.process_id.clone(),
            },
        )
        .await
        .map(|_| ())
    }

    /// Re-checks live runtime activity so `Resume` never cancels or restarts a turn that is
    /// actively executing a tool call, background launch, runtime MCP call, child command, or
    /// waiting on running helpers/sub-agents.
    fn turn_has_active_work(
        &self,
        room: &RuntimeSession,
        agent_id: &str,
        notice_run_id: Option<&str>,
    ) -> bool {
        let activity = self.agent_activity_for_session(room);
        if let Some(entry) = activity.get(agent_id) {
            if entry
                .liveness
                .waiting_on
                .as_ref()
                .is_some_and(|wait| wait.kind != AgentWaitKind::Provider)
            {
                return true;
            }
        }
        let run_id = notice_run_id.map(str::to_owned).or_else(|| {
            self.owned
                .provider_store
                .try_get_agent_run_for_projection(room.id(), agent_id)
                .or_else(|| {
                    self.owned
                        .provider_run_projection
                        .get_for_agent(room.id(), agent_id)
                })
                .map(|run| run.id().to_owned())
        });
        if let Some(run_id) = run_id.as_deref() {
            if self
                .owned
                .prompt_activity
                .read()
                .get(run_id)
                .and_then(crate::app::ActivePromptState::running_tool)
                .is_some()
            {
                return true;
            }
            if self.owned.runtime_tool_call_activity.active_count(run_id) > 0 {
                return true;
            }
            let turn_started_at_ms = self
                .owned
                .active_turns
                .get(run_id)
                .map(|turn| turn.started_at_ms);
            if crate::runtime::process_resources::has_running_child_for_key(
                run_id,
                turn_started_at_ms,
                crate::session::unix_epoch_ms(),
            ) {
                return true;
            }
        }
        if self
            .owned
            .agent_run_waiters
            .awaited()
            .iter()
            .any(|wait| wait.caller == agent_id)
        {
            return true;
        }
        let yielded = crate::runtime::projection::YieldedSources::of_room(
            &self.owned.durable_state_store,
            room.id(),
            &self.owned.agent_store.get_session_sub_agents(room.id()),
        );
        yielded
            .children
            .iter()
            .any(|child| child.parent_id == agent_id && child.task_id.is_some())
    }

    /// Stops the stalled turn and, unless the answer was Cancel, starts it again: in the same
    /// agent, in a replacement, or, for a workflow step, through its run's own resume.
    pub async fn recover_stalled_turn(
        &self,
        notice: &StallNotice,
        agent: &AgentInstance,
        prompt: &PromptQueueItem,
        action: RecoveryAction,
    ) -> Result<(), DaemonError> {
        let workflow_run = prompt
            .workflow_run_id()
            .zip(prompt.workflow_node_run_id())
            .map(|(run, _)| run.to_owned());
        if workflow_run.is_some() && action == RecoveryAction::StartFresh {
            // Refused before anything stops: the turn keeps running.
            return Err(DaemonError::LocalTransport {
                operation: "recover stalled turn",
                message:
                    "A workflow step is recovered with Resume or Cancel, not in a fresh agent."
                        .into(),
            });
        }
        if action == RecoveryAction::StartFresh {
            agent.refuse_copy_of_visitors_agent("recover stalled turn")?;
        }
        if action == RecoveryAction::Resume {
            if let Ok(room) = self.stall_room(&notice.room) {
                if self.turn_has_active_work(&room, agent.id(), notice.run.as_deref()) {
                    tracing::info!(
                        room_id = %notice.room,
                        agent_id = %agent.id(),
                        prompt_id = %prompt.id(),
                        "skipping recover_stalled_turn Resume because live tool, process, or helper work is active"
                    );
                    return Ok(());
                }
            }
        }
        let attachment = self.ensure_agent_message_attachment(&notice.room, agent)?;
        let cancellation = self
            .cancel_agent_prompt_if_matches_with_external_authority(
                &notice.room,
                agent.id(),
                &attachment,
                Some(prompt.id()),
                None,
            )
            .await?;
        if let Some(dispatch) = cancellation.dispatch {
            self.spawn_prompt_abort(dispatch, self.provider_runtime_lanes.clone());
        }
        if action == RecoveryAction::Cancel {
            return Ok(());
        }
        self.wait_for_stall_cancellation(notice).await?;
        if let Some(workflow_run) = workflow_run {
            // The cancel stopped the step and kept its turn envelope: the run's resume sends
            // the same step again, so its answer still completes the node and moves the run on.
            let (resumed, _) = self
                .execute_workflow_resume_run_request(crate::local::ResumeWorkflowRunRequest {
                    session_id: notice.room.clone(),
                    workflow_run_ref: workflow_run,
                })
                .await;
            return resumed.map(|_| ());
        }
        if action == RecoveryAction::StartFresh {
            let notes = self
                .owned
                .stall_recovery_notes(&notice.room, agent.id(), prompt.id());
            let fresh = self.spawn_stall_replacement(agent, &notice.id()).await?;
            self.retry_stalled_prompt(&fresh, prompt, notes.as_deref())
                .await
        } else {
            self.retry_stalled_prompt(agent, prompt, None).await
        }
    }

    async fn wait_for_stall_cancellation(&self, notice: &StallNotice) -> Result<(), DaemonError> {
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                let sequence = self.session_projection_session_change_sequence(&notice.room);
                let room = self.owned.session_store.get_session(&notice.room)?;
                if self.owned.prompt_state_owner.active_prompt_for_agent(&room, &notice.agent)
                    .is_none_or(|prompt| prompt.id() != notice.prompt) {
                    return Ok(());
                }
                self.wait_for_session_projection_session_change_after(&notice.room, sequence).await;
            }
        })
        .await
        .map_err(|_| DaemonError::LocalTransport {
            operation: "recover stalled turn",
            message: "The provider has not confirmed the stop. Wait for the turn to end before trying again.".into(),
        })?
    }

    async fn spawn_stall_replacement(
        &self,
        agent: &AgentInstance,
        id: &str,
    ) -> Result<AgentInstance, DaemonError> {
        let mut request = CreateAgentRequest::new(agent.session_id(), agent.provider())
            .with_owner_user_id(agent.owner_user_id())
            .with_account_profile(agent.provider_account_profile())
            .with_spawn_key(id);
        request.stall_recovery = true;
        request.works_for_a_guest = agent.works_for_a_guest();
        request.model = agent.model().map(str::to_owned);
        request.effort = agent.effort().map(str::to_owned);
        request.worktree_id = agent.worktree_id().map(str::to_owned);
        request.max_context_tokens = agent.max_context_tokens();
        request.execution_mode_override = agent.execution_mode_override();
        request.permission_level_override = agent.permission_level_override();
        if let Some(parent) = agent.parent_agent_id() {
            request = request.with_parent(&self.owned.agent_store.get_agent(parent)?);
        }
        if let Some(remote) = agent.remote_execution() {
            request.kernel_ref = Some(remote.worker_kernel_id.clone());
        }
        let replacement = self.spawn_agent(request).await?;
        self.owned
            .copy_agent_instructions(agent.id(), &replacement)?;
        Ok(replacement)
    }

    /// `original` once more, as the prompt `id`, told to go on from what is already done.
    pub fn interrupted_request_again(
        &self,
        agent: &AgentInstance,
        original: &PromptQueueItem,
        id: String,
        notes: Option<&str>,
    ) -> Result<crate::app::KernelPreparedPromptSubmission, DaemonError> {
        let room = agent.session_id();
        let attachment = self.ensure_agent_message_attachment(room, agent)?;
        let mut context = "Continue the interrupted request. Check the current state and pick up from the progress already made.".to_owned();
        if let Some(notes) = notes {
            context.push_str("\n\nNotes from the previous agent:\n");
            context.push_str(notes);
        }
        let mut prompt = PromptQueueItem::new(
            id,
            attachment,
            agent.id(),
            original.prompt(),
            PromptStatus::Queued,
        )
        .with_attachments(original.attachments().to_vec())
        .with_hidden_system_context(context);
        if original.a_guest_wrote() {
            let guest = crate::session::PromptWriter::Guest;
            prompt.mark_written_by(guest, crate::session::unix_epoch_ms());
        }
        let mut prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: room.into(),
            prompt,
            force_queue: false,
            refresh_projection: true,
        };
        prepared.prepare_task_prompt_identity(|| self.owned.session_store.reserve_prompt_id())?;
        Ok(prepared)
    }

    pub async fn retry_stalled_prompt(
        &self,
        agent: &AgentInstance,
        original: &PromptQueueItem,
        notes: Option<&str>,
    ) -> Result<(), DaemonError> {
        let prepared = self.interrupted_request_again(
            agent,
            original,
            self.owned.session_store.reserve_prompt_id(),
            notes,
        )?;
        let submission = self.submit_prepared_prompt(prepared).await?;
        if let Some(dispatch) = submission.dispatch {
            self.spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(dispatch) = submission.remote_dispatch {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
        Ok(())
    }

    /// Row 1601: continues once after a mid-turn provider process crash (`ProviderCrashed`).
    /// When the provider preserves a resumable conversation session, send a continuation
    /// instruction instead of re-sending the original prompt verbatim so already-executed
    /// steps are not triggered a second time.
    pub async fn continue_crashed_prompt(
        &self,
        agent: &AgentInstance,
        original: &PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let room = agent.session_id();
        let attachment = self.ensure_agent_message_attachment(room, agent)?;
        let has_resume_session = !agent.provider_resume_state().is_empty();
        let mut prompt = if has_resume_session {
            PromptQueueItem::new(
                self.owned.session_store.reserve_prompt_id(),
                attachment,
                agent.id(),
                "Continue from where the previous turn was interrupted. Do not repeat any steps, commands, or actions you already completed.",
                PromptStatus::Queued,
            )
            .with_hidden_system_context(format!(
                "The previous provider process stopped unexpectedly before finishing the reply. Your resumed conversation already contains the original request and any steps executed before the crash; check the current state and finish only the remaining work without repeating already executed steps.\n\nThe interrupted request was:\n{}",
                original.prompt(),
            ))
        } else {
            PromptQueueItem::new(
                self.owned.session_store.reserve_prompt_id(),
                attachment,
                agent.id(),
                original.prompt(),
                PromptStatus::Queued,
            )
            .with_attachments(original.attachments().to_vec())
            .with_hidden_system_context(
                "Continue the interrupted request. The previous provider process stopped unexpectedly mid-turn; check the current state first and do not repeat any steps, commands, or actions already completed.",
            )
        };
        if original.a_guest_wrote() {
            let guest = crate::session::PromptWriter::Guest;
            prompt.mark_written_by(guest, crate::session::unix_epoch_ms());
        }
        let mut prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: room.into(),
            prompt,
            force_queue: false,
            refresh_projection: true,
        };
        prepared.prepare_task_prompt_identity(|| self.owned.session_store.reserve_prompt_id())?;
        let submission = self.submit_prepared_prompt(prepared).await?;
        if let Some(dispatch) = submission.dispatch {
            self.spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(dispatch) = submission.remote_dispatch {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
        Ok(())
    }
}
