// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-09 / MP-10 / MP-11 A02: authenticated source/task admission.
use super::*;
use crate::durable_state::agent_lifecycle::{
    self as ledger, ExecutionState, Operation, Outcome, Registration,
};
use crate::runtime::state::agent_inbox_sender::SenderRelation;
impl KernelRuntimeState {
    pub async fn dispatch_agent_event_tool(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        name: &str,
        args: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        if !self.owned.config_projection.snapshot().room_agent_tools {
            return Err(ledger::error("room event tools are disabled"));
        }
        let actor = run
            .agent_instance_id()
            .ok_or_else(|| ledger::error("provider has no agent"))?;
        let current_run = self
            .owned
            .provider_store
            .get_tool_run_for_agent(run.session_id(), actor)
            .ok_or_else(|| ledger::error("provider run unavailable"))?;
        if current_run.id() != run.id() {
            return Err(ledger::error("stale provider tool authority"));
        }
        let reply = self
            .dispatch_agent_event_tool_for(run.session_id(), actor, Some(run), name, args)
            .await;
        super::super::jobs::refusal::tool_reply(name, reply)
    }
    /// A10: a leased agent's event tools reach the home ledger, which owns
    /// its waiting state and wake ordering. The forwarded context must name
    /// the current lease, worker run and running home prompt.
    pub async fn dispatch_leased_agent_event_tool(
        &self,
        context: &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        name: &str,
        args: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        if !self.owned.config_projection.snapshot().room_agent_tools {
            return Err(ledger::error("room event tools are disabled"));
        }
        if context.home_prompt_id.is_none() {
            let error = if super::super::jobs::refusal::is_job_tool(name) {
                super::super::jobs::refusal::BUILD_TURN_REQUIRED
            } else {
                "leased event tools need the running home prompt"
            };
            return super::super::jobs::refusal::tool_reply(name, Err(ledger::error(error)));
        }
        let agent = self.authorize_forwarded_workspace_context(context)?;
        let mut reply = self
            .dispatch_agent_event_tool_for(&context.home_session_id, agent.id(), None, name, args)
            .await;
        if let Ok(result) = reply.as_mut() {
            self.with_working_question(&context.home_session_id, agent.id(), None, result)
                .await;
        }
        super::super::jobs::refusal::tool_reply(name, reply)
    }
    /// A10-S02: a message turn that interrupted a waiting task tends to reuse
    /// that task's ids to wait again. Name this turn's own ids, and say that
    /// the earlier wait continues without it.
    fn earlier_turn_origin_refusal(
        &self,
        room: &str,
        actor: &str,
        running_prompt: &str,
        origin: Option<&str>,
    ) -> Result<String, DaemonError> {
        let tasks = self
            .owned
            .durable_state_store
            .agent_tasks(Some(room), Some(actor))?;
        let ids = match tasks.iter().find(|t| t.prompt_id == running_prompt) {
            Some(task) => format!(
                "This turn's work_id is `{}` and its origin_prompt_id is `{running_prompt}`.",
                task.task_id
            ),
            None => format!("This turn's origin_prompt_id is `{running_prompt}`."),
        };
        let earlier_waits = origin.is_some_and(|origin| {
            tasks.iter().any(|t| {
                t.state == ledger::ExecutionState::Waiting
                    && (t.prompt_id == origin || t.task_id == origin)
            })
        });
        Ok(if earlier_waits {
            format!(
                "origin_prompt_id names an earlier turn that is still waiting; that wait continues without this turn. Do not yield on it again: finish this turn now (an answer is optional). {ids}"
            )
        } else {
            format!(
                "origin_prompt_id is not this running turn's; never reuse ids from an earlier turn. {ids}"
            )
        })
    }
    /// A tool call refused for want of a running turn names, in the kernel log, what the turn
    /// authority held at that moment, so the turn that lost its authority can be found.
    pub fn log_refused_turn_tool(
        &self,
        session: &crate::session::RuntimeSession,
        actor: &str,
        run: Option<&crate::provider::RuntimeProviderRun>,
        tool: &str,
        args: &serde_json::Value,
        refusal: &str,
    ) {
        let task = args["work_id"].as_str().and_then(|task| {
            self.owned
                .durable_state_store
                .agent_task(task)
                .ok()
                .flatten()
        });
        crate::logging::info_with_fields(
            "runtime.agent_events",
            "a turn tool was refused",
            serde_json::json!({
                "refusal": refusal, "tool": tool, "room_id": session.id(), "agent_id": actor,
                "provider_run_id": run.map(|run| run.id()),
                "origin_prompt_id": args["origin_prompt_id"].as_str(),
                "work_id": args["work_id"].as_str(),
                "task_state": task.as_ref().map(|task| &task.state),
                "task_prompt_id": task.as_ref().map(|task| &task.prompt_id),
                "turn": self.owned.prompt_state_owner.turn_authority_snapshot(session.id(), actor),
            }),
        );
    }
    async fn dispatch_agent_event_tool_for(
        &self,
        room: &str,
        actor: &str,
        run: Option<&crate::provider::RuntimeProviderRun>,
        name: &str,
        args: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let missing = crate::transport::runtime_tools::missing_agent_event_arguments(name, &args);
        if !missing.is_empty() {
            let missing = missing
                .iter()
                .map(|field| format!("`{field}`"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(ledger::error(format!(
                "{name} is missing its required argument {missing}; call it again with every required argument"
            )));
        }
        let session = self.owned.session_store.get_session(room)?;
        let prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, actor);
        let prompt = match prompt {
            Some(prompt) if prompt.status() == crate::session::PromptStatus::Running => prompt,
            other => {
                let refusal = if other.is_none() {
                    "no running turn"
                } else {
                    "stale turn authority"
                };
                self.log_refused_turn_tool(&session, actor, run, name, &args, refusal);
                return Err(ledger::error(refusal));
            }
        };
        if args["origin_prompt_id"].as_str() != Some(prompt.id()) {
            return Err(ledger::error(self.earlier_turn_origin_refusal(
                room,
                actor,
                prompt.id(),
                args["origin_prompt_id"].as_str(),
            )?));
        }
        let task_id = args["work_id"]
            .as_str()
            .ok_or_else(|| ledger::error("work_id required"))?;
        let tasks = self
            .owned
            .durable_state_store
            .agent_tasks(Some(room), Some(actor))?;
        let task = tasks
            .iter()
            .find(|t| t.task_id == task_id && t.prompt_id == prompt.id())
            .ok_or_else(|| {
                ledger::error(match tasks.iter().find(|t| t.prompt_id == prompt.id()) {
                    Some(current) => format!(
                        "work_id unknown in this room and turn. This turn's work_id is `{}` and its origin_prompt_id is `{}`. Use these exact IDs to retry.",
                        current.task_id, prompt.id()
                    ),
                    None => "work_id unknown in this room and turn".to_owned(),
                })
            })?;
        // The accepted wait owns the turn boundary. Inbox handling can still
        // settle racing outcomes, without admitting new work or replacing the wait.
        if task.wait.is_some() && !matches!(name, "chariox.events.inbox" | "chariox.events.ack") {
            return Err(ledger::accepted_wait_error(&task.reason));
        }
        let now = crate::session::unix_epoch_ms();
        let turn = ledger::InboxReader {
            task: task.task_id.clone(),
            prompt: prompt.id().to_owned(),
        };
        let payload = match name {
            "chariox.events.inbox" => self.read_agent_inbox(room, actor, Some(turn), &args)?,
            "chariox.events.subscriptions" => self.agent_subscription_listing(task, &args)?,
            "chariox.events.unsubscribe" => {
                let id = args["registration_id"]
                    .as_str()
                    .ok_or_else(|| ledger::error("registration_id required"))?;
                self.owned
                    .durable_state_store
                    .agent_lifecycle(Operation::Unsubscribe {
                        task: task_id.into(),
                        prompt: prompt.id().into(),
                        registration: id.into(),
                    })?;
                self.end_peer_follow_on_other_kernel(actor, id).await;
                serde_json::json!({"unsubscribed":id})
            }
            "chariox.events.subscribe" if other_kernel(&args).is_some() => {
                let kernel = other_kernel(&args).unwrap_or_default();
                let peer_room = args["room"]
                    .as_str()
                    .map(str::trim)
                    .filter(|room| !room.is_empty())
                    .ok_or_else(|| {
                        ledger::error("room required to follow an agent on another kernel")
                    })?;
                let source = args["source_id"]
                    .as_str()
                    .ok_or_else(|| ledger::error("source_id required"))?;
                match self.resolve_peer_kernel(kernel).await? {
                    Some(kernel) => {
                        self.subscribe_peer_on_other_kernel(
                            actor,
                            task_id,
                            prompt.id(),
                            &kernel,
                            peer_room,
                            source,
                        )
                        .await?
                    }
                    None if peer_room != room => self.subscribe_peer_in_other_room(
                        &session,
                        actor,
                        task_id,
                        prompt.id(),
                        &args,
                        peer_room,
                    )?,
                    None => {
                        return Err(ledger::error(
                            "that kernel is this one; follow an agent of this room without `kernel`",
                        ));
                    }
                }
            }
            "chariox.events.subscribe" if other_room(&args, room).is_some() => self
                .subscribe_peer_in_other_room(
                    &session,
                    actor,
                    task_id,
                    prompt.id(),
                    &args,
                    other_room(&args, room).unwrap_or_default(),
                )?,
            "chariox.events.subscribe" => {
                let source = args["source_id"]
                    .as_str()
                    .ok_or_else(|| ledger::error("source_id required"))?;
                let agents = self.session_agents(room);
                let delegate = agents.iter().any(|a| a.id() == source && a.id() != actor);
                let room_tasks = self
                    .owned
                    .durable_state_store
                    .agent_tasks(Some(room), None)?;
                let peer_task = room_tasks
                    .iter()
                    .any(|t| t.task_id == source && t.agent_id != actor);
                let peer = {
                    let followed = room_tasks
                        .iter()
                        .find(|t| t.task_id == source)
                        .map_or(source, |t| t.agent_id.as_str());
                    match (
                        agents.iter().find(|a| a.id() == actor),
                        agents.iter().find(|a| a.id() == followed),
                    ) {
                        (Some(me), Some(other)) if other.id() != actor => {
                            SenderRelation::of(me, Some(other), |id, target| {
                                self.owned.agent_store.is_ancestor(id, target)
                            }) == SenderRelation::Peer
                        }
                        _ => false,
                    }
                };
                let workflow = session.workflow_runs().iter().any(|w| {
                    w.id() == source
                        && !matches!(
                            w.status(),
                            crate::session::WorkflowRunStatus::Completed
                                | crate::session::WorkflowRunStatus::Failed
                                | crate::session::WorkflowRunStatus::Stopped
                        )
                });
                if !delegate && !workflow && !peer_task {
                    return Err(ledger::error(
                        "source unavailable or no longer live in this room; to follow an agent or prompt of another room of yours, pass that room as `room`",
                    ));
                }
                let obligation = args["obligation_id"].as_str().map(str::to_owned);
                let id = obligation
                    .as_ref()
                    .map(|id| format!("completion-{id}"))
                    .unwrap_or_else(|| format!("subscription-{:032x}", rand::random::<u128>()));
                self.owned
                    .durable_state_store
                    .agent_lifecycle(Operation::Subscribe {
                        task: task_id.into(),
                        prompt: prompt.id().into(),
                        registration: Registration {
                            id: id.clone(),
                            task_id: task_id.into(),
                            source_id: source.into(),
                            obligation_id: obligation,
                            source_cursor: args["source_cursor"].as_u64().unwrap_or(0),
                            live: true,
                            peer,
                        },
                    })?;
                serde_json::json!({"registration_id":id})
            }
            "chariox.events.ack" => {
                self.ack_agent_inbox(room, actor, Some(turn), &args, now)
                    .await?
            }
            "chariox.events.yield" => {
                let ids: Vec<String> = serde_json::from_value(args["registration_ids"].clone())
                    .map_err(|_| ledger::error("registration_ids required"))?;
                let deadline = match args.get("deadline_ms") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => Some(
                        value
                            .as_u64()
                            .ok_or_else(|| ledger::error("deadline_ms must be an integer"))?,
                    ),
                };
                if let Some(deadline) = deadline.filter(|deadline| *deadline <= now) {
                    return Err(ledger::error(format!(
                        "deadline_ms {deadline} is not in the future: it is an absolute Unix time in milliseconds, not a duration; now_ms is {now}, so a wait of N seconds is now_ms + N*1000"
                    )));
                }
                let cancel: Vec<String> = match args.get("cancel") {
                    None | Some(serde_json::Value::Null) => vec![],
                    Some(value) => serde_json::from_value(value.clone())
                        .map_err(|_| ledger::error("cancel must be a list of wake ids"))?,
                };
                for wake_id in &cancel {
                    self.dispatch_agent_wake_tool(
                        run,
                        "chariox.events.cancel_wake",
                        &serde_json::json!({ "wake_id": wake_id }),
                        task,
                    )
                    .await?;
                }
                let Outcome::Task(yielded) =
                    self.owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Yield {
                            task: task_id.into(),
                            prompt: prompt.id().into(),
                            registrations: ids,
                            cursor: args["inbox_cursor"]
                                .as_u64()
                                .ok_or_else(|| ledger::error("inbox_cursor required"))?,
                            deadline,
                            reason: args["reason"].as_str().unwrap_or_default().into(),
                            now,
                        })?
                else {
                    unreachable!()
                };
                let mut result = serde_json::json!({"yield_requested":true,"waiting_commits_at_native_settlement":true,"next_action":"End this turn so the kernel can deliver the wake. You may read and acknowledge an inbox event if you already have one to handle."});
                self.schedule_yielded_turn_settle_check(
                    room,
                    actor,
                    std::time::Duration::from_millis(
                        super::super::agent_inbox_delivery::yield_turn_settle_grace_ms()
                            .saturating_add(250),
                    ),
                );
                let registrations = self
                    .owned
                    .durable_state_store
                    .agent_registrations(task_id)?;
                if let Some(open) = open_work_line(&yielded, &registrations) {
                    result["open_work_not_waited_on"] = open.into();
                }
                result
            }
            "chariox.events.blocked" => {
                let task = task_id.to_owned();
                let reason = args["reason"].as_str().unwrap_or_default().to_owned();
                let reply = Some(ledger::QuestionReply {
                    label: args["reply_label"]
                        .as_str()
                        .map(|text| text.trim().to_owned())
                        .filter(|text| !text.is_empty()),
                    placeholder: args["reply_placeholder"]
                        .as_str()
                        .map(|text| text.trim().to_owned())
                        .filter(|text| !text.is_empty()),
                });
                // A person holds the agent's browser: no other work of the agent gets past that,
                // and the kernel continues the task itself when they return control.
                let operation =
                    if super::super::agent_task_human_control_wait::describes_human_control_wait(
                        &reason,
                    ) {
                        Operation::BlockForQuestion {
                            task,
                            prompt: prompt.id().to_owned(),
                            reason,
                            reply,
                        }
                    } else {
                        Operation::AskOwner {
                            task,
                            prompt: prompt.id().to_owned(),
                            reason,
                            reply,
                        }
                    };
                let result = self.owned.durable_state_store.agent_lifecycle(operation)?;
                let mut blocked = true;
                if let Outcome::Task(task) = result {
                    // Other work of the task still runs: it keeps working and the question stays
                    // open beside it (`agent_working_question`).
                    blocked = task.state == ledger::ExecutionState::Blocked;
                    if blocked {
                        self.ensure_task_owner_interaction(task).await?;
                    }
                }
                serde_json::json!({"blocked":blocked})
            }
            "chariox.jobs.run"
            | "chariox.jobs.status"
            | "chariox.jobs.cancel"
            | "chariox.jobs.list" => self.dispatch_job_tool(run, name, &args, task).await?,
            "chariox.events.cancel_wait" => {
                let caller = self.owned.agent_store.get_agent(actor)?;
                let target_id = if let Some(reference) = args["agent"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let agents = self.owned.agent_store.get_session_agents(room);
                    let target = agents
                        .iter()
                        .find(|a| {
                            a.id() == reference
                                || a.agent_ref() == reference
                                || a.alias() == Some(reference)
                        })
                        .ok_or_else(|| {
                            ledger::error(format!("agent `{reference}` not found in this room"))
                        })?;
                    self.owned.ensure_agent_owner(
                        target.id(),
                        caller.owner_user_id(),
                        "cancel agent wait",
                    )?;
                    target.id().to_string()
                } else {
                    actor.to_string()
                };
                let owner =
                    self.room_member_user_id_in(session.owner_user_id(), caller.owner_user_id());
                let all_tasks = self
                    .owned
                    .durable_state_store
                    .agent_tasks(Some(room), Some(&target_id))?;
                let goal_task_ids: std::collections::HashSet<String> = all_tasks
                    .iter()
                    .filter(|t| t.goal.is_some())
                    .map(|t| t.task_id.clone())
                    .collect();
                let waiting_tasks: Vec<_> = all_tasks
                    .iter()
                    .filter(|t| t.state == ledger::ExecutionState::Waiting && t.wait.is_some())
                    .cloned()
                    .collect();
                let mut cancelled_waits = Vec::new();
                let mut cancelled_wakes = Vec::new();
                let mut skipped_goal_waits = Vec::new();
                let mut all_stopped = Vec::new();
                let mut any_notice = false;
                let mut any_wait_closed = false;
                for waiting_task in waiting_tasks {
                    let Some(wait) = waiting_task.wait.as_ref() else {
                        continue;
                    };
                    // Row 3046: goal waits end only with their goal; keep them and stop normal waits.
                    if waiting_task.goal.is_some() {
                        if !skipped_goal_waits.contains(&waiting_task.task_id) {
                            skipped_goal_waits.push(waiting_task.task_id);
                        }
                        continue;
                    }
                    match self.owned.durable_state_store.agent_lifecycle(
                        Operation::CancelOwnerWait {
                            task: waiting_task.task_id.clone(),
                            room: room.to_string(),
                            owner: owner.clone(),
                            started_at_ms: wait.started_at_ms,
                        },
                    ) {
                        Ok(Outcome::OwnerCancelled {
                            wakes: stopped,
                            notice,
                        }) => {
                            self.owned.record_wait_cancelled(&waiting_task);
                            any_notice |= notice;
                            any_wait_closed = true;
                            for wake in stopped {
                                if !cancelled_wakes.contains(&wake.id) {
                                    cancelled_wakes.push(wake.id.clone());
                                }
                                all_stopped.push(wake);
                            }
                            if !cancelled_waits.contains(&waiting_task.task_id) {
                                cancelled_waits.push(waiting_task.task_id);
                            }
                        }
                        Err(DaemonError::MachineRequest { code, .. })
                            if code == ledger::WAIT_ALREADY_ENDED_CODE
                                || code == ledger::WAIT_HAS_OTHER_OPEN_WORK_CODE =>
                        {
                            // Wait ended concurrently or shares the task with non-wait obligations:
                            // the per-wake pass below stops any remaining individual wakes.
                        }
                        Err(err) => return Err(err),
                        Ok(_) => unreachable!(),
                    }
                }
                // Row 1256 / Row 3046: also cancel live detached or per-wake non-card, non-goal
                // wakes on `target_id` and coalesce every cancelled wake into one combined notice.
                let remaining_wakes: Vec<_> = self
                    .owned
                    .durable_state_store
                    .agent_live_wakes(room)?
                    .into_iter()
                    .filter(|w| w.agent_id == target_id)
                    .collect();
                for wake in remaining_wakes {
                    if matches!(wake.kind.as_str(), "owner_wait" | "interaction") {
                        continue;
                    }
                    if goal_task_ids.contains(&wake.task_id) {
                        if !skipped_goal_waits.contains(&wake.task_id) {
                            skipped_goal_waits.push(wake.task_id);
                        }
                        continue;
                    }
                    if cancelled_wakes.contains(&wake.id) {
                        continue;
                    }
                    match self.owned.durable_state_store.agent_lifecycle(
                        Operation::CancelOwnerWake {
                            id: wake.id.clone(),
                            room: room.to_string(),
                            owner: owner.clone(),
                        },
                    ) {
                        Ok(Outcome::OwnerCancelled {
                            wakes: stopped,
                            notice,
                        }) => {
                            any_notice |= notice;
                            for stopped_wake in stopped {
                                if !cancelled_wakes.contains(&stopped_wake.id) {
                                    cancelled_wakes.push(stopped_wake.id.clone());
                                }
                                if !cancelled_waits.contains(&stopped_wake.task_id) {
                                    cancelled_waits.push(stopped_wake.task_id.clone());
                                }
                                all_stopped.push(stopped_wake);
                            }
                        }
                        Err(DaemonError::MachineRequest { code, .. })
                            if code == ledger::WAIT_ALREADY_ENDED_CODE => {}
                        Err(err) => return Err(err),
                        Ok(_) => unreachable!(),
                    }
                }
                let mut stopped_with_status = Vec::with_capacity(all_stopped.len());
                for wake in &all_stopped {
                    let command_stopped = self.stop_cancelled_wait_source_only(wake).await;
                    stopped_with_status.push((wake, command_stopped));
                }
                if !stopped_with_status.is_empty() {
                    self.tell_agent_waits_cancelled(&stopped_with_status, any_notice)
                        .await;
                }
                // Tell the agent before clearing the unread dot so the cancel notice itself does
                // not leave an unread dot behind on the closed wait.
                for wake in &all_stopped {
                    if crate::durable_state::agent_lifecycle::owner_wait_closed(wake) {
                        self.record_owner_cancelled_wait_if_closed(wake);
                    } else if let Some(task) = all_tasks.iter().find(|t| t.task_id == wake.task_id)
                    {
                        if task.state == ExecutionState::Waiting
                            || !self.owned.has_live_detached_timers(task)
                        {
                            self.owned.record_wait_cancelled(task);
                        }
                    }
                }
                if any_wait_closed {
                    self.owned
                        .session_store
                        .clear_agent_unread_output(room, &target_id)?;
                }
                self.refresh_wake_projection(room);
                let mut payload = serde_json::json!({
                    "agent_id": target_id,
                    "cancelled_waits": cancelled_waits,
                    "cancelled_wakes": cancelled_wakes,
                    "skipped_goal_waits": skipped_goal_waits,
                });
                if !skipped_goal_waits.is_empty() {
                    payload["note"] =
                        serde_json::json!("Goal waits were kept; stop the goal to end them.");
                }
                payload
            }
            "chariox.agents.hide_sub_agents" => {
                let caller = self.owned.agent_store.get_agent(actor)?;
                let target_id = if let Some(reference) = args["agent"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let agents = self.owned.agent_store.get_session_agents(room);
                    let target = agents
                        .iter()
                        .find(|a| {
                            a.id() == reference
                                || a.agent_ref() == reference
                                || a.alias() == Some(reference)
                        })
                        .ok_or_else(|| {
                            ledger::error(format!("agent `{reference}` not found in this room"))
                        })?;
                    target.id().to_string()
                } else {
                    actor.to_string()
                };
                let hidden = args["hidden"].as_bool().unwrap_or(true);
                let affected = self.hide_sub_agents_in_session(
                    &crate::local::HideSubAgentsRequest {
                        session_id: room.to_string(),
                        agent_id: target_id.clone(),
                        hidden,
                    },
                    caller.owner_user_id(),
                )?;
                self.publish_changed_agent_trees();
                serde_json::json!({
                    "session_id": room,
                    "agent_id": target_id,
                    "hidden": hidden,
                    "affected_agent_ids": affected,
                })
            }
            "chariox.events.timer"
            | "chariox.events.process"
            | "chariox.events.terminal"
            | "chariox.events.cancel_wake"
            | "chariox.events.wakes" => {
                self.dispatch_agent_wake_tool(run, name, &args, task)
                    .await?
            }
            _ => return Err(ledger::error("unknown event tool")),
        };
        Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload })
    }
}

/// One plain line for the work a yield does not wait on. It stays open: its outcome reaches the
/// agent in a later turn, or the agent cancels it with `cancel_wake`.
fn open_work_line(
    task: &ledger::AgentTaskExecution,
    registrations: &[Registration],
) -> Option<String> {
    let waited: &[String] = task.wait.as_ref().map_or(&[], |w| &w.registration_ids);
    let open: Vec<String> = task
        .obligations
        .iter()
        .filter(|o| o.needs_live_source())
        .filter(|o| {
            !registrations
                .iter()
                .any(|r| r.obligation_id.as_deref() == Some(&o.id) && waited.contains(&r.id))
        })
        .map(|o| format!("{} {}", o.kind, o.resource_id.as_deref().unwrap_or(&o.id)))
        .collect();
    (!open.is_empty()).then(|| format!("Still open and not waited on: {}.", open.join(", ")))
}

/// The kernel named by a subscribe that follows an agent on another kernel of the owner.
fn other_kernel(args: &serde_json::Value) -> Option<&str> {
    args["kernel"]
        .as_str()
        .map(str::trim)
        .filter(|kernel| !kernel.is_empty())
}

/// The room named by a subscribe that follows an agent outside the caller's room.
fn other_room<'a>(args: &'a serde_json::Value, room: &str) -> Option<&'a str> {
    args["room"]
        .as_str()
        .map(str::trim)
        .filter(|other| !other.is_empty() && *other != room)
}

impl KernelRuntimeState {
    /// A peer in another room of the owner is followed by its address there, or one of its tasks
    /// by the task or prompt id; its turns end in that room and reach this task as peer events.
    fn subscribe_peer_in_other_room(
        &self,
        session: &crate::session::RuntimeSession,
        actor: &str,
        task_id: &str,
        prompt_id: &str,
        args: &serde_json::Value,
        other: &str,
    ) -> Result<serde_json::Value, DaemonError> {
        let source = args["source_id"]
            .as_str()
            .ok_or_else(|| ledger::error("source_id required"))?;
        let caller = self.owned.agent_store.get_agent(actor)?;
        let task = self
            .owned
            .durable_state_store
            .agent_tasks(Some(other), None)?
            .into_iter()
            .find(|t| t.task_id == source || t.prompt_id == source);
        // A task is followed with the same reach as its agent.
        let peer = self.resolve_message_target(
            session,
            &caller,
            Some(other),
            task.as_ref().map_or(source, |t| t.agent_id.as_str()),
        )?;
        let followed = task.as_ref().map_or(peer.id(), |_| source);
        let id = format!("subscription-{:032x}", rand::random::<u128>());
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::Subscribe {
                task: task_id.into(),
                prompt: prompt_id.into(),
                registration: Registration {
                    id: id.clone(),
                    task_id: task_id.into(),
                    source_id: followed.into(),
                    obligation_id: None,
                    source_cursor: args["source_cursor"].as_u64().unwrap_or(0),
                    live: true,
                    peer: true,
                },
            })?;
        let peer_name = peer
            .alias()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| peer.agent_ref());
        if !peer_name.is_empty() {
            let _ = self
                .owned
                .durable_state_store
                .set_agent_registration_label(&id, &format!("agent {peer_name}"));
        }
        Ok(
            serde_json::json!({"registration_id":id,"source_id":followed,"agent_id":peer.id(),"room":other}),
        )
    }
}
