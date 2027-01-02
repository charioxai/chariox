//! Row 554: an agent that is idle with nothing armed is stranded, and nothing says so. The kernel
//! helps and never blocks (Miguel 11-12, "the kernel must not park or block agents"):
//!
//! 1. a turn that ends with background commands still running gets each one adopted as a wake;
//! 2. a turn that ends saying it waits, with nothing armed, gets a backstop timer;
//! 3. a turn end is never refused: both are best effort, and a failure is only logged;
//! 4. a message queued for an idle agent with nothing armed starts its turn.
//!
//! Each tells the agent what the kernel did, in a notice next to its turn.
use super::adopted_process_wake::{self as adopted, AdoptedDetail};
use super::*;
use crate::durable_state::agent_lifecycle::{
    AgentTaskExecution, AgentWake, ExecutionState, Operation, DEFAULT_WAIT_TIMEOUT_MS,
};

pub mod stated_wait;
use self::stated_wait::stated_wait;

/// What a backstop timer's label starts with; the delivery of its firing reads it.
pub const BACKSTOP_LABEL: &str = "backstop for a stated wait";

pub fn is_kernel_backstop(wake: &AgentWake) -> bool {
    wake.kind == "timer" && wake.detail["kernel_origin"] == "stated_wait_backstop"
}

/// `HH:MM` UTC of a Unix time in milliseconds.
fn clock_utc(ms: u64) -> String {
    let minutes = ms / 60_000 % (24 * 60);
    format!("{:02}:{:02} UTC", minutes / 60, minutes % 60)
}

fn kernel_wake(task: &AgentTaskExecution, kind: &str, label: String, now: u64) -> AgentWake {
    let id = format!("wake-{:032x}", rand::random::<u128>());
    AgentWake {
        registration_id: format!("completion-{id}"),
        id,
        task_id: task.task_id.clone(),
        room_id: task.room_id.clone(),
        agent_id: task.agent_id.clone(),
        kind: kind.into(),
        label,
        state: String::new(),
        created_at_ms: now,
        verified_at_ms: None,
        next_due_ms: None,
        interval_ms: None,
        summary: String::new(),
        detail: serde_json::Value::Null,
        command: vec![],
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
    }
}

impl KernelRuntimeOwnedState {
    /// Nothing will start a turn of `agent`: it runs no turn and has none queued, none of its tasks
    /// works, waits or is blocked, the owner did not stop it, and no wake of it is live.
    pub fn agent_has_nothing_armed(&self, room: &str, agent: &str) -> Result<bool, DaemonError> {
        Ok(self.what_arms_agent(room, agent)?.is_none())
    }

    /// What would start a turn of `agent` by itself, named; `None` when nothing would.
    pub fn what_arms_agent(&self, room: &str, agent: &str) -> Result<Option<String>, DaemonError> {
        let session = self.session_store.get_session(room)?;
        if self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .is_some()
        {
            return Ok(Some("a turn is running".into()));
        }
        if session
            .queued_prompts_for_agent(agent)
            .is_some_and(|queued| !queued.is_empty())
        {
            return Ok(Some("a prompt is queued".into()));
        }
        let store = &self.durable_state_store;
        let tasks = store.agent_tasks(Some(room), Some(agent))?;
        if let Some(task) = tasks.iter().find(|task| {
            matches!(
                task.state,
                ExecutionState::Working | ExecutionState::Waiting | ExecutionState::Blocked
            )
        }) {
            return Ok(Some(format!(
                "its work (work_id {}) is {:?}",
                task.task_id, task.state
            )));
        }
        if tasks.last().is_some_and(|task| task.stopped_by_owner()) {
            return Ok(Some("the owner stopped it".into()));
        }
        // A backstop of an earlier task covered an idle interval a later turn ended: it holds nobody.
        let latest = tasks.last().map(|task| task.task_id.as_str());
        Ok(store
            .agent_wakes(Some(room), Some(agent))?
            .iter()
            .find(|wake| {
                matches!(wake.state.as_str(), "scheduled" | "starting" | "running")
                    // An adopted command may never end (a server the agent left up): the agent is
                    // idle all the same, and a message must not wait for that command.
                    && wake.kind != adopted::KIND
                    // A declared wait ends at the agent's next turn, which a message starts.
                    && !super::turn_start_waits::is_declared(wake)
                    && !(is_kernel_backstop(wake)
                        && Some(wake.task_id.as_str()) != latest)
            })
            .map(|wake| {
                format!(
                    "wake `{}` ({}) of work_id {} is {}",
                    wake.label, wake.kind, wake.task_id, wake.state
                )
            }))
    }

    /// Cell 4: a message waits for its recipient's next turn, and an idle agent with nothing armed
    /// has none coming. Its queued messages are released, so the next delivery starts its turn
    /// with them. True when any were.
    pub fn release_queued_for_stranded(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<bool, DaemonError> {
        let store = &self.durable_state_store;
        let queued = store.agent_queued_messages(room, Some(agent))?;
        if queued.is_empty() || !self.agent_has_nothing_armed(room, agent)? {
            return Ok(false);
        }
        let mut released = false;
        for event in queued {
            // The recipient read it, or the person cancelled it, since the look.
            released |= store
                .agent_lifecycle(Operation::ReleaseQueuedMessage {
                    room: room.into(),
                    agent: agent.into(),
                    sequence: event.sequence,
                })
                .is_ok();
        }
        Ok(released)
    }

    /// The provider process of `run` and the processes of its own the kernel tracks.
    pub fn provider_pids_of_run(&self, run: &str) -> std::collections::BTreeSet<u32> {
        self.provider_process_tracking
            .read()
            .processes
            .values()
            .filter(|process| process.owner_provider_run_ids.iter().any(|id| id == run))
            .flat_map(|process| {
                process
                    .pid
                    .into_iter()
                    .chain(process.endpoint_identity.as_ref().map(|id| id.pid))
            })
            .collect()
    }

    /// Cells 1 and 2, as the agent's turn ends and before the ledger settles it: what would leave
    /// the agent stranded gets a wake, and the agent is told. Never refuses the end of the turn.
    pub fn arm_wakes_at_turn_end(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
        run: &str,
        answer: &str,
    ) {
        if let Err(error) = self.try_arm_wakes_at_turn_end(room, agent, prompt, run, answer) {
            tracing::warn!(%error, room_id=%room, agent_id=%agent, prompt_id=%prompt,
                "row 554: a turn ended without the wakes the kernel could not arm for it");
        }
    }

    /// Arms any provider-native Antigravity schedule timers or repeating cron schedules recorded
    /// for `run` when a schedule-only pause settled or restarted the child for an unclaimed urgent
    /// steer. When `yield_if_not_yielded` is true (turn settlement), one-shot timers also put the
    /// task into `Waiting`; mid-turn handovers arm them without ending the resumed turn.
    pub fn arm_handed_over_antigravity_timers(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
        run: &str,
        yield_if_not_yielded: bool,
    ) -> Result<bool, DaemonError> {
        let handed_over = crate::provider::antigravity_runtime::take_handed_over_timers(run);
        if handed_over.is_empty() && !yield_if_not_yielded {
            return Ok(false);
        }
        let store = &self.durable_state_store;
        let Some(task) = store.agent_turn_task(room, agent, prompt)? else {
            return Ok(false);
        };
        if task.state != ExecutionState::Working {
            return Ok(false);
        }
        let now = crate::session::unix_epoch_ms();
        let workflow_binding = store.agent_task_workflow(&task.task_id)?;
        let is_workflow_task = workflow_binding.is_some();
        // When a workflow step has already delivered its valid completion output, arm nothing,
        // yield on nothing, and silently cancel any still-scheduled `provider_schedule` wakes
        // owned by this task so `Operation::Settle` transitions the task to `Done` and workflow
        // completion marks the node `Completed` without firing again.
        if let Some((wf_run_id, wf_node_run_id)) = workflow_binding.as_ref() {
            if self.workflow_prompt_has_completion_output(room, wf_run_id, wf_node_run_id, run) {
                for wake in store.agent_live_wakes_for_agent(room, agent)? {
                    if wake.task_id == task.task_id
                        && wake.detail["kernel_origin"] == "provider_schedule"
                    {
                        if let Err(error) = store.agent_lifecycle(Operation::SettleSupersededWake {
                            id: wake.id.clone(),
                        }) {
                            tracing::warn!(
                                %error,
                                room_id = %room,
                                agent_id = %agent,
                                wake_id = %wake.id,
                                "row 3051: could not cancel workflow provider_schedule wake after completion output"
                            );
                        }
                    }
                }
                return Ok(false);
            }
        }
        if handed_over.is_empty() {
            // A workflow step woken by an earlier firing of a handed-over repeating cron wake
            // may finish its check-in turn before emitting final output; re-yield onto its
            // still-scheduled recurring cron wake so it waits for the next occurrence instead of
            // falling into a missing-output follow-up.
            if yield_if_not_yielded && is_workflow_task && task.wait.is_none() {
                let existing_cron_wakes: Vec<_> = store
                    .agent_live_wakes_for_agent(room, agent)?
                    .into_iter()
                    .filter(|wake| {
                        wake.task_id == task.task_id
                            && wake.state == "scheduled"
                            && wake.next_due_ms.is_some()
                            && wake.detail["kernel_origin"] == "provider_schedule"
                            && wake
                                .detail
                                .get("cron_expression")
                                .and_then(serde_json::Value::as_str)
                                .is_some_and(|expr| !expr.is_empty())
                    })
                    .collect();
                if !existing_cron_wakes.is_empty() {
                    let max_due_ms = existing_cron_wakes
                        .iter()
                        .filter_map(|wake| wake.next_due_ms)
                        .max()
                        .unwrap_or(now.saturating_add(1_000));
                    let reason = existing_cron_wakes[0].label.clone();
                    let regs: Vec<String> = existing_cron_wakes
                        .into_iter()
                        .map(|wake| wake.registration_id)
                        .collect();
                    let _ = store.agent_lifecycle(Operation::Yield {
                        task: task.task_id.clone(),
                        prompt: task.prompt_id.clone(),
                        registrations: regs,
                        cursor: 0,
                        deadline: Some(max_due_ms.saturating_add(60_000)),
                        reason,
                        now,
                    })?;
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let mut armed_regs = Vec::new();
        let mut armed_triggers = Vec::new();
        let mut max_due_ms = now.saturating_add(1_000);
        let mut first_label = None;
        let owner_user_id = self
            .session_store
            .get_session(room)
            .map(|session| session.owner_user_id().to_string())
            .unwrap_or_else(|_| task.owner_user_id.clone());
        for timer in handed_over {
            match timer.spec {
                crate::provider::antigravity_runtime::AntigravityScheduleSpec::OneShot {
                    due_at_ms,
                } => {
                    let due_ms = due_at_ms.max(now.saturating_add(1_000));
                    max_due_ms = max_due_ms.max(due_ms);
                    if first_label.is_none() {
                        first_label = Some(timer.label.clone());
                    }
                    let mut wake = kernel_wake(&task, "timer", timer.label.clone(), now);
                    wake.state = "scheduled".into();
                    wake.next_due_ms = Some(due_ms);
                    wake.detail = serde_json::json!({
                        "kernel_origin": "provider_schedule",
                        "prompt": timer.prompt,
                    });
                    let registration_id = wake.registration_id.clone();
                    match self.arm_wake_source(&task, &wake) {
                        Ok(()) => armed_regs.push(registration_id),
                        Err(error) => tracing::warn!(
                            %error,
                            room_id=%room,
                            agent_id=%agent,
                            prompt_id=%prompt,
                            label=%timer.label,
                            "row 3051: handed-over Antigravity one-shot schedule timer could not be armed"
                        ),
                    }
                }
                crate::provider::antigravity_runtime::AntigravityScheduleSpec::Cron {
                    expression,
                    timezone,
                    max_iterations,
                    is_daemon: _,
                } if is_workflow_task => {
                    // A workflow step is supervised by its task wait (`task.wait`), not by a
                    // standalone `AgentTrigger`. Arm the repeating cron as a durable task wake
                    // whose `cron_expression`, `cron_timezone`, and `max_iterations` are
                    // rescheduled by `wakes::fire_one` until `max_iterations` is reached or the
                    // workflow step completes, fails, stops, or its run ends.
                    let due_ms = match crate::session::WorkflowScheduleTrigger::cron(
                        expression.clone(),
                        timezone.clone(),
                    )
                    .next_run_after_ms(now)
                    {
                        Ok(next) => next,
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                room_id=%room,
                                agent_id=%agent,
                                prompt_id=%prompt,
                                label=%timer.label,
                                cron_expression=%expression,
                                cron_timezone=%timezone,
                                "row 3051: could not compute next run for handed-over workflow cron; falling back to 60s"
                            );
                            now.saturating_add(60_000)
                        }
                    }
                    .max(now.saturating_add(1_000));
                    max_due_ms = max_due_ms.max(due_ms);
                    if first_label.is_none() {
                        first_label = Some(timer.label.clone());
                    }
                    let mut wake = kernel_wake(&task, "timer", timer.label.clone(), now);
                    wake.state = "scheduled".into();
                    wake.next_due_ms = Some(due_ms);
                    let mut detail = serde_json::json!({
                        "kernel_origin": "provider_schedule",
                        "prompt": timer.prompt,
                        "cron_expression": expression,
                        "cron_timezone": timezone,
                    });
                    if let Some(limit) = max_iterations {
                        detail["max_iterations"] = serde_json::json!(limit);
                    }
                    wake.detail = detail;
                    let registration_id = wake.registration_id.clone();
                    match self.arm_wake_source(&task, &wake) {
                        Ok(()) => armed_regs.push(registration_id),
                        Err(error) => tracing::warn!(
                            %error,
                            room_id=%room,
                            agent_id=%agent,
                            prompt_id=%prompt,
                            label=%timer.label,
                            "row 3051: handed-over Antigravity workflow cron timer could not be armed"
                        ),
                    }
                }
                crate::provider::antigravity_runtime::AntigravityScheduleSpec::Cron {
                    expression,
                    timezone,
                    max_iterations,
                    is_daemon,
                } => {
                    let (repeat, max_runs) = match max_iterations {
                        Some(1) => (crate::session::AgentTriggerRepeat::Once, None),
                        other => (crate::session::AgentTriggerRepeat::Every, other),
                    };
                    let schedule = crate::session::AgentSchedule {
                        trigger: crate::session::WorkflowScheduleTrigger::cron(
                            expression, timezone,
                        ),
                        repeat,
                        overlap_policy: crate::session::WorkflowScheduleOverlapPolicy::Skip,
                        max_runs,
                    };
                    let created = self.session_store.write().create_agent_schedule_trigger(
                        room,
                        agent,
                        &owner_user_id,
                        schedule,
                        crate::session::AgentTriggerBusyPolicy::Queue,
                        (!timer.prompt.is_empty()).then_some(timer.prompt),
                    );
                    match created {
                        Ok(trigger) => {
                            if !is_daemon {
                                if let Err(error) = store.record_handed_over_schedule_trigger(
                                    room,
                                    agent,
                                    trigger.id(),
                                ) {
                                    tracing::warn!(
                                        %error,
                                        room_id=%room,
                                        agent_id=%agent,
                                        trigger_id=%trigger.id(),
                                        "row 3051: could not record Stop link for handed-over schedule trigger"
                                    );
                                }
                            }
                            armed_triggers.push(trigger.id().to_string());
                        }
                        Err(error) => tracing::warn!(
                            %error,
                            room_id=%room,
                            agent_id=%agent,
                            prompt_id=%prompt,
                            label=%timer.label,
                            "row 3051: handed-over Antigravity repeating schedule could not be created"
                        ),
                    }
                }
            }
        }
        if !armed_triggers.is_empty() {
            if let Err(error) = self.persist_agent_trigger_session(room, "agent_trigger_created") {
                tracing::warn!(
                    %error,
                    room_id=%room,
                    agent_id=%agent,
                    "row 3051: handed-over repeating schedule triggers could not be persisted"
                );
            }
        }
        crate::logging::info_with_fields(
            "daemon.provider.antigravity",
            "armed durable kernel timers and schedule triggers handed over from Antigravity schedule pause",
            serde_json::json!({
                "room_id": room,
                "agent_id": agent,
                "prompt_id": prompt,
                "provider_run_id": run,
                "armed_timers": armed_regs.len(),
                "armed_schedule_triggers": armed_triggers.len(),
                "already_yielded": task.wait.is_some(),
                "yield_if_not_yielded": yield_if_not_yielded,
            }),
        );
        let armed_any = !armed_regs.is_empty() || !armed_triggers.is_empty();
        if yield_if_not_yielded && task.wait.is_none() && !armed_regs.is_empty() {
            let reason = first_label.unwrap_or_else(|| "scheduled timer".to_string());
            let _ = store.agent_lifecycle(Operation::Yield {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                registrations: armed_regs,
                cursor: 0,
                deadline: Some(max_due_ms.saturating_add(60_000)),
                reason,
                now,
            })?;
        }
        Ok(armed_any)
    }

    fn try_arm_wakes_at_turn_end(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
        run: &str,
        answer: &str,
    ) -> Result<(), DaemonError> {
        let store = &self.durable_state_store;
        let Some(task) = store.agent_turn_task(room, agent, prompt)? else {
            return Ok(());
        };
        let phrase = stated_wait(answer);
        if task.state != ExecutionState::Working {
            crate::provider::antigravity_runtime::clear_handed_over_timers(run);
            return Ok(());
        }
        // A yield is the agent's own choice of what to wait for: the kernel adds nothing to it,
        // except arming any provider-native schedules handed over beside that yield.
        if let Some(wait) = task.wait.as_ref() {
            let _ = self.arm_handed_over_antigravity_timers(room, agent, prompt, run, false)?;
            if let Some(phrase) = phrase.as_deref() {
                self.record_internal_notice_for_agent(
                    room,
                    None,
                    Some(agent),
                    self.attachment_store.list_session_attachment_ids(room),
                    format!(
                        "Kernel: your turn ended saying \"{phrase}\"; you wait on {}, and those wakes start your next turn.",
                        wait.registration_ids.join(", ")
                    ),
                );
            }
            return Ok(());
        }
        let wakes = store.agent_live_wakes_for_agent(room, agent)?;
        let now = crate::session::unix_epoch_ms();
        let mut told = Vec::new();

        let covered: std::collections::BTreeSet<u32> = wakes
            .iter()
            .filter(|wake| matches!(wake.state.as_str(), "scheduled" | "starting" | "running"))
            .filter_map(|wake| {
                if wake.kind != adopted::KIND {
                    return wake.pid;
                }
                adopted::AdoptedProcessDriver::detail(wake)
                    .ok()
                    .filter(AdoptedDetail::same_process)
                    .map(|detail| detail.pid)
            })
            .collect();
        let provider = self
            .provider_store
            .get_run(run)
            .map(|run| run.provider().to_string())
            .unwrap_or_default();
        let found = adopted::left_running(
            run,
            crate::provider::process_owner::current_marker().as_deref(),
            &provider,
            &self.provider_pids_of_run(run),
            &covered,
        );
        for background in found.iter().take(adopted::MAX_ADOPTED) {
            let mut wake = kernel_wake(&task, adopted::KIND, background.command.clone(), now);
            wake.state = "starting".into();
            wake.pid = Some(background.pid);
            wake.detail = serde_json::to_value(background.detail())
                .map_err(|_| crate::durable_state::agent_lifecycle::error("adopted wake detail"))?;
            match self.arm_wake_source(&task, &wake) {
                Ok(()) => told.push(format!(
                    "your turn ended with `{}` still running; you show as waiting on it and are woken with its exit code when it ends",
                    background.command
                )),
                Err(error) => tracing::warn!(%error, command=%background.command,
                    "row 554: a background command could not be adopted"),
            }
        }
        if found.len() > adopted::MAX_ADOPTED {
            told.push(format!(
                "{} more commands were left running and were not adopted",
                found.len() - adopted::MAX_ADOPTED
            ));
        }

        // Row 3051: hand over provider-native Antigravity `schedule` timers after adopting any
        // detached programs left running, so neither adopted programs nor kernel safety backstops
        // (when every handed-over timer fails to arm) are skipped.
        let handed_over_timers =
            self.arm_handed_over_antigravity_timers(room, agent, prompt, run, true)?;

        if !handed_over_timers {
            if let Some(phrase) = phrase.as_deref() {
                // Check against the pre-adoption `task` and `wakes` snapshots so an auto-adopted
                // leftover process from this turn does not suppress a stated-wait backstop.
                if !self.has_armed_wake_for_stated_wait(room, agent, &task, &wakes)? {
                    // The rescue is once: a turn whose prompt is the delivery of a fired
                    // backstop does not arm another one — a lane that only restates its wait
                    // would burn a turn every interval while nothing is pending (20A7 11-27,
                    // row 554: ~30 lanes looping on exactly that). The binding is the firing's
                    // own delivery of THIS prompt; a backstop steered into a turn that started
                    // on its own did not start it, so that turn keeps its rescue.
                    let rescued =
                        match store.agent_event_for_prompt(room, agent, &task.prompt_id)? {
                            Some(event) if event.target_prompt_id.is_none() => {
                                matches!(event.kind.as_str(), "timer_fired" | "source_completed")
                                    && [&event.payload, &event.payload["public_answer"]]
                                        .into_iter()
                                        .any(|payload| {
                                            payload["kind"] == "timer"
                                                && payload["kernel_origin"]
                                                    == "stated_wait_backstop"
                                        })
                            }
                            _ => false,
                        };
                    if rescued {
                        told.push(format!(
                        "your turn ended saying \"{phrase}\"; this turn was the backstop the kernel armed for it, so the kernel will not arm another; register a wake yourself, or start a turn when it changes"
                    ));
                    } else {
                        let due = now + DEFAULT_WAIT_TIMEOUT_MS;
                        let mut wake =
                            kernel_wake(&task, "timer", format!("{BACKSTOP_LABEL}: {phrase}"), now);
                        wake.detail = serde_json::json!({"kernel_origin": "stated_wait_backstop"});
                        wake.state = "scheduled".into();
                        wake.next_due_ms = Some(due);
                        match self.arm_wake_source(&task, &wake) {
                        Ok(()) => told.push(format!(
                            "your turn ended saying \"{phrase}\" with nothing armed; the kernel armed a backstop timer for {} (in {} minutes) and will wake you then if nothing else does",
                            clock_utc(due),
                            DEFAULT_WAIT_TIMEOUT_MS / 60_000
                        )),
                        Err(error) => tracing::warn!(%error, "row 554: a backstop timer could not be armed"),
                    }
                    }
                }
            }
        }

        for line in told {
            self.record_internal_notice_for_agent(
                room,
                None,
                Some(agent),
                self.attachment_store.list_session_attachment_ids(room),
                format!("Kernel: {line}."),
            );
        }
        Ok(())
    }

    /// Row 1035: whether `agent` in `room` already holds a live wake or open wake-bearing
    /// obligation — on the ending turn or on another open turn — that will wake it without a
    /// stated-wait backstop timer.
    fn has_armed_wake_for_stated_wait(
        &self,
        room: &str,
        agent: &str,
        task: &AgentTaskExecution,
        wakes: &[AgentWake],
    ) -> Result<bool, DaemonError> {
        if task.obligations.iter().any(|o| o.needs_live_source())
            || wakes.iter().any(|wake| {
                matches!(wake.state.as_str(), "scheduled" | "starting" | "running")
                    && wake.task_id == task.task_id
            })
        {
            return Ok(true);
        }
        let tasks = self
            .durable_state_store
            .agent_tasks_with_live_work(room, agent)?;
        let has_live_wake = wakes.iter().any(|wake| {
            if !matches!(wake.state.as_str(), "scheduled" | "starting" | "running") {
                return false;
            }
            if wake.task_id == task.task_id {
                return true;
            }
            // Superseded earlier kernel backstops are retired without waking (agent_inbox_delivery).
            if is_kernel_backstop(wake) {
                return false;
            }
            // Earlier declared waits end when a new turn starts (turn_start_waits).
            if super::turn_start_waits::is_declared(wake) {
                return false;
            }
            // Auto-adopted leftovers may be long-lived servers that never exit; explicit
            // `chariox.events.process` PID handovers (`HandedOver`) are intentional wakes.
            if wake.kind == adopted::KIND
                && serde_json::from_value::<AdoptedDetail>(wake.detail.clone())
                    .map(|detail| detail.adoption != adopted::Adoption::HandedOver)
                    .unwrap_or(true)
            {
                return false;
            }
            let Some(holder) = tasks.iter().find(|t| t.task_id == wake.task_id) else {
                return false;
            };
            match holder.state {
                ExecutionState::Blocked | ExecutionState::Cancelled => false,
                ExecutionState::Done => holder.obligations.iter().any(|o| {
                    o.id == wake.id && o.outlives_turn() && o.dispatch_state != "cancel_requested"
                }),
                ExecutionState::Working | ExecutionState::Waiting => holder
                    .obligations
                    .iter()
                    .find(|o| o.id == wake.id)
                    .is_none_or(|o| o.dispatch_state != "cancel_requested"),
            }
        });
        if has_live_wake {
            return Ok(true);
        }
        // Non-wake live obligations held by earlier turns (e.g. a running child delegate,
        // workflow run, or peer follow whose completion wakes this agent).
        Ok(tasks
            .iter()
            .filter(|other| other.task_id != task.task_id)
            .any(|other| {
                let allows = |o: &crate::durable_state::agent_lifecycle::AgentObligation| {
                    if !o.needs_live_source() || o.dispatch_state == "cancel_requested" {
                        return false;
                    }
                    if wakes.iter().any(|w| w.id == o.id)
                        || matches!(
                            o.kind.as_str(),
                            "timer" | "process" | "adopted_process" | "terminal" | "job"
                        )
                    {
                        return false;
                    }
                    true
                };
                match other.state {
                    ExecutionState::Waiting => other.obligations.iter().any(allows),
                    ExecutionState::Done => other
                        .obligations
                        .iter()
                        .any(|o| o.outlives_turn() && allows(o)),
                    ExecutionState::Working
                    | ExecutionState::Blocked
                    | ExecutionState::Cancelled => false,
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::stated_wait;

    #[test]
    fn stated_wait_cases() {
        {
            eprintln!("case: a_stated_wait_is_the_sentence_that_says_it");
            assert_eq!(
                stated_wait("Pushed the PR. Waiting for the review.").as_deref(),
                Some("Waiting for the review")
            );
            assert_eq!(
                stated_wait("Done.\nI will wake me when the build is green, awaiting the farm")
                    .as_deref(),
                Some("I will wake me when the build is green, awaiting the farm")
            );
        }
        {
            eprintln!("case: an_answer_that_waits_for_nothing_states_no_wait");
            assert_eq!(stated_wait("All done, nothing to wait for."), None);
            assert_eq!(
                stated_wait("The fix is in. I am not waiting for anything."),
                None
            );
            assert_eq!(stated_wait(""), None);
            // Row 868, 20A7 12-02: a summary that quoted the new client wording ("Waiting on: …") armed
            // a backstop, and its firing was a turn for nothing. A quoted wait is not the agent's.
        }
        {
            eprintln!("case: a_quoted_wait_phrase_states_no_wait");
            assert_eq!(
                stated_wait(
                    "Wording: the web app now says \"Waiting on: …\" and shows declared waits"
                ),
                None
            );
            assert_eq!(
                stated_wait("The label reads `waiting for review` now."),
                None
            );
            assert_eq!(
                stated_wait("Pushed it. Waiting for the \"build\" check.").as_deref(),
                Some("Waiting for the \"build\" check")
            );
        }
        {
            eprintln!("case: parked_work_does_not_veto_the_agents_wait");
            let answer = "I'm waiting for review while the branch is parked";
            assert_eq!(stated_wait(answer).as_deref(), Some(answer));
            assert_eq!(
                stated_wait("The agent is parked, still waiting on review"),
                None
            );
            assert_eq!(stated_wait("We are parked, awaiting review"), None);
        }
    }

    /// Row 554, 20A7 11-27: the fleet's own negations and parked answers armed backstops for
    /// nothing, and each firing burned a turn of the lane.
    #[test]
    fn a_negated_or_parked_answer_states_no_wait() {
        assert_eq!(
            stated_wait("Nothing was waiting on it, so I closed it."),
            None
        );
        assert_eq!(
            stated_wait("Still waiting for nothing else; the only new event was a timer backstop."),
            None
        );
        assert_eq!(
            stated_wait("The lane is parked for the night, still waiting on the morning review."),
            None
        );
        assert_eq!(
            stated_wait("Waiting for the review of the branch I parked yesterday.").as_deref(),
            Some("Waiting for the review of the branch I parked yesterday"),
            "parked as a plain word describes the work, not the agent's own idle state"
        );
    }

    #[test]
    fn only_the_end_of_a_long_answer_is_read() {
        let long = format!("Waiting for the review. {}", "All done. ".repeat(300));
        assert_eq!(stated_wait(&long), None);
    }

    /// Row 825: PR bodies, status reports, coordination handoffs, bullet lists and tables
    /// mentioning "waiting" are finished answers, not stated waits.
    #[test]
    fn pr_bodies_and_status_reports_mentioning_waiting_state_no_wait() {
        let cases = [
            "Fixes a bug where tasks waiting for a wake leaked timers.",
            "Added a regression test for helpers waiting on child completion.",
            "This PR fixes spurious backstop timers when waiting for review.",
            "Ensures the parent will be woken when the child finishes.",
            "The worker will wait for the lock before writing.",
            "Handles sessions awaiting approval cleanly.",
            "Avoids waiting for stale heartbeats during reconnect.",
            "Before this fix, the helper was waiting on an orphaned timer.",
            "Waiting for a lock caused a deadlock in the relay.",
            "Waiting on review should not arm a backstop timer.",
            "Waiting on a stale lock blocks the relay.",
            "Waiting for the reply runs the backstop twice.",
            "PR #1851 is open and waiting on review.",
            "PR #1851: waiting on review.",
            "PR #1851 — waiting on review.",
            "Opened PR #1851 (waiting on review).",
            "Row 825 complete on branch `rt18/825`.\n\n## Draft PR\nTitle: Fix wake backstop\nBody:\nFixes spurious wakes on completed turns.\nWaiting on review.",
            "Committed on branch `rt18/825`.\n\n**Draft PR body:**\nFixes spurious wakes on idle turns. Waiting on review.",
            "PR body: Fixes row 825. Waiting on review.",
            "COORDINATION_REQUEST (L17-B):\n- PR #1844: ready to merge\n- PR #1845: waiting on review\n- All helpers finished.",
            "- Committed fix on branch rt18/825\n- Waiting on review",
            "| Row | PR | Status |\n| --- | --- | --- |\n| 825 | #1901 | Waiting on review |",
            "## Waiting on review\nAll helpers finished and cleaned up.",
            "Opened PR #1851. Waiting on review.\n\n## Cleanup\nStopped kernel PID 12345 and removed temp state.",
        ];
        for answer in cases {
            assert_eq!(
                stated_wait(answer),
                None,
                "finished report or PR body must not arm a backstop: {answer:?}"
            );
        }
    }

    /// Row 825: quoted text, code blocks, questions, conditionals, past tense and negations
    /// are not stated waits.
    #[test]
    fn quoted_code_questions_conditionals_and_past_tense_state_no_wait() {
        let long_fence = format!(
            "Draft PR body:\n```markdown\n{}\nWaiting for the review.\n```",
            "Details about the patch. ".repeat(80)
        );
        let cases = [
            "Draft PR:\n```markdown\nWaiting for the review.\n```",
            long_fence.as_str(),
            "> Waiting for the review.",
            "Tested `Waiting for the review.` in the unit suite.",
            "The PR body contained \"waiting for\" and 'Waiting on review'.",
            "Are you waiting for anything else?",
            "Should I be waiting on CI?",
            "Will I be woken when it finishes?",
            "If I am waiting for a child, the kernel arms a timer.",
            "When I am waiting on a build, it wakes me.",
            "I was waiting for the build earlier, now it is done.",
            "We were waiting on CI before the fix.",
            "Done waiting for CI.",
            "Finished waiting for the build.",
            "Don't wake me when it finishes.",
            "Waiting on nothing else.",
        ];
        for answer in cases {
            assert_eq!(
                stated_wait(answer),
                None,
                "non-authorial, past, conditional or interrogative text must not arm a backstop: {answer:?}"
            );
        }
    }

    /// Row 554 + Row 825: genuine stated waits at turn end still match cleanly.
    #[test]
    fn genuine_stated_waits_still_match() {
        let cases = [
            (
                "Pushed the PR. Waiting for the review.",
                "Waiting for the review",
            ),
            (
                "Waiting for the child to finish.",
                "Waiting for the child to finish",
            ),
            (
                "Still waiting on CI to pass.",
                "Still waiting on CI to pass",
            ),
            (
                "Now waiting for @worker-1's reply.",
                "Now waiting for @worker-1's reply",
            ),
            (
                "I am waiting for the deploy to finish.",
                "I am waiting for the deploy to finish",
            ),
            (
                "I'm waiting on the build result.",
                "I'm waiting on the build result",
            ),
            (
                "We are awaiting the farm run.",
                "We are awaiting the farm run",
            ),
            (
                "Started the build and am waiting for it to finish.",
                "Started the build and am waiting for it to finish",
            ),
            (
                "Kicked off the deploy; I will wait for it to finish.",
                "Kicked off the deploy; I will wait for it to finish",
            ),
            (
                "Triggered the job, I'll wait on the worker.",
                "Triggered the job, I'll wait on the worker",
            ),
            ("Will wait for the review.", "Will wait for the review"),
            (
                "I will be woken when the child finishes.",
                "I will be woken when the child finishes",
            ),
            (
                "I'll be woken when the job ends.",
                "I'll be woken when the job ends",
            ),
            (
                "Wake me when the tests pass.",
                "Wake me when the tests pass",
            ),
            (
                "The timer will wake me when it finishes.",
                "The timer will wake me when it finishes",
            ),
            (
                "Waiting for \"deploy-prod\" to finish.",
                "Waiting for \"deploy-prod\" to finish",
            ),
            (
                "## Summary\nPushed the branch and started the job.\n\nI am waiting for the build to finish.",
                "I am waiting for the build to finish",
            ),
            (
                "Waiting for CI runs to finish.",
                "Waiting for CI runs to finish",
            ),
            (
                "Still waiting on the farm runs.",
                "Still waiting on the farm runs",
            ),
            (
                "Waiting for the provider runs to finish.",
                "Waiting for the provider runs to finish",
            ),
            (
                "Waiting for the nightly builds and test runs.",
                "Waiting for the nightly builds and test runs",
            ),
        ];
        for (answer, expected) in cases {
            assert_eq!(
                stated_wait(answer).as_deref(),
                Some(expected),
                "genuine stated wait must still match: {answer:?}"
            );
        }
    }

    /// Row 825 review P2 (#1): stripped code, quote, and parenthetical placeholders must remain
    /// tokens so third-person subjects and negations cannot vanish into an empty prefix.
    #[test]
    fn stripped_placeholders_do_not_drop_subjects_or_negations() {
        let non_waits = [
            "`worker-1` waiting for approval.",
            "`PR #1851` waiting on review.",
            "`child` will be woken when it finishes.",
            "I am `not` waiting for anything.",
            "\"worker-1\" waiting for approval.",
            "(PR #1851) waiting on review.",
        ];
        for answer in non_waits {
            assert_eq!(
                stated_wait(answer),
                None,
                "stripped code/quote/paren subject or negation must not arm a backstop: {answer:?}"
            );
        }

        let real_waits = [
            (
                "Waiting for `deploy-prod` to finish.",
                "Waiting for `deploy-prod` to finish",
            ),
            (
                "I am waiting for `deploy-prod`.",
                "I am waiting for `deploy-prod`",
            ),
        ];
        for (answer, expected) in real_waits {
            assert_eq!(
                stated_wait(answer).as_deref(),
                Some(expected),
                "quoted/code object must still match genuine wait: {answer:?}"
            );
        }
    }

    /// Row 825 review P2 (#2): sub-headed and multi-paragraph draft PR / artifact sections remain
    /// suppressed until an equal/higher-level heading or horizontal rule ends them.
    #[test]
    fn subheaded_and_multiparagraph_artifact_sections_stay_suppressed() {
        let non_waits = [
            "Row 825 complete on branch `rt18/825`.\n\n## Draft PR\n\n### Summary\nFixes spurious backstops.\n\n### Verification\nRan unit tests.\n\n### Status\nWaiting on review.",
            "# Draft PR\n\nSummary\n-------\nFixes spurious backstops.\n\nWaiting on review.",
            "Committed on branch `rt18/825`.\n\n**Draft PR body:**\nTitle: Fix wake backstop\n\nWaiting on review.",
            "Committed on branch `rt18/825`.\n\nPR body: Title: Fix wake backstop\n\nWaiting on review.",
            "Committed on branch `rt18/825`.\n\n**Draft PR body:**\n### Summary\nFixes wake backstop.\n\n### Status\nWaiting on review.",
        ];
        for answer in non_waits {
            assert_eq!(
                stated_wait(answer),
                None,
                "sub-headed or multi-paragraph artifact section must not arm a backstop: {answer:?}"
            );
        }

        let real_waits = [
            (
                "## Draft PR\n\n### Summary\nFixes wake backstop.\n\n## Next steps\nI am waiting for the review.",
                "I am waiting for the review",
            ),
            (
                "## Draft PR\n\n### Summary\nFixes wake backstop.\n\n---\n\nI am waiting for the review.",
                "I am waiting for the review",
            ),
            (
                "**Draft PR body:**\nTitle: Fix wake backstop\n\n## Next steps\nI am waiting for the review.",
                "I am waiting for the review",
            ),
        ];
        for (answer, expected) in real_waits {
            assert_eq!(
                stated_wait(answer).as_deref(),
                Some(expected),
                "wait after exiting an artifact section must still match: {answer:?}"
            );
        }
    }

    /// Row 825 review P2 (#3): conditional lead-in clauses ("If X, <wait>", "When X, <wait>")
    /// must exclude the consequence clause while preserving genuine "While X, I'm waiting" waits.
    #[test]
    fn conditional_leadin_clauses_exclude_consequence_waits() {
        let non_waits = [
            "If a child is running, the kernel will wake me.",
            "When a wake fires, I will be woken.",
            "If CI fails, I'll wait for the retry.",
            "If nothing is armed, I am waiting for the backstop.",
            "Unless the build passes, we will wait for the next run.",
            "In case the job stalls, the timer will wake me.",
            "Whenever a job exits, the kernel wakes me when it finishes.",
            "Assuming the timer fires, I will be woken.",
            "So if CI fails, I'll wait for the retry.",
        ];
        for answer in non_waits {
            assert_eq!(
                stated_wait(answer),
                None,
                "conditional consequence clause must not arm a backstop: {answer:?}"
            );
        }

        let real_waits = [
            (
                "While CI runs, I'm waiting for it.",
                "While CI runs, I'm waiting for it",
            ),
            (
                "If the old test failed, I fixed it; I am waiting for CI.",
                "If the old test failed, I fixed it; I am waiting for CI",
            ),
        ];
        for (answer, expected) in real_waits {
            assert_eq!(
                stated_wait(answer).as_deref(),
                Some(expected),
                "non-conditional wait after while/semicolon must still match: {answer:?}"
            );
        }
    }

    /// Row 825 review P3 (#4): a bare `PR: <url>` or `Pull request: <url>` line must not suppress
    /// a following explicit wait, while clause-separated `PR: waiting` and `## PR` stay rejected.
    #[test]
    fn pr_url_label_does_not_suppress_following_genuine_wait() {
        let real_waits = [
            (
                "PR: https://github.com/charioxai/chariox/pull/1965\nI am waiting for the review.",
                "I am waiting for the review",
            ),
            (
                "Pull request: https://github.com/charioxai/chariox/pull/1965\nI am waiting for the review.",
                "I am waiting for the review",
            ),
            (
                "PR: https://github.com/charioxai/chariox/pull/1965\n\nI am waiting for the review.",
                "I am waiting for the review",
            ),
        ];
        for (answer, expected) in real_waits {
            assert_eq!(
                stated_wait(answer).as_deref(),
                Some(expected),
                "genuine wait after a PR URL line must match: {answer:?}"
            );
        }

        let non_waits = [
            "PR: waiting on review.",
            "## PR\nTitle: Fix wake backstop\n\nWaiting on review.",
        ];
        for answer in non_waits {
            assert_eq!(
                stated_wait(answer),
                None,
                "PR status line or ## PR section must still be rejected: {answer:?}"
            );
        }
    }
}
