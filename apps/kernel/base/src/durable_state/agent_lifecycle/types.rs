// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 A02: shared task projection and writer commands.
use super::DaemonError;
use serde::{Deserialize, Serialize};
use std::sync::mpsc;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionState {
    Working,
    Waiting,
    Blocked,
    Done,
    Cancelled,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskOwnerAction {
    /// The agent itself asked the owner something and waits for the answer.
    Question,
}

/// What an agent's own question says about its free-text answer box: the label and the placeholder
/// the card shows. An agent that gives neither gets a plain box with no text of the kernel's own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

/// What unblocks a blocked task and the commands that settle it. Read by clients with the task, so
/// the agent's row says what to do; the kernel adds it to the projection and never stores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskUnblock {
    pub steps: String,
    pub resume_command: String,
    pub cancel_command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTaskExecution {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<super::goals::AgentGoal>,
    pub task_id: String,
    pub room_id: String,
    #[serde(default)]
    pub owner_user_id: String,
    pub agent_id: String,
    pub prompt_id: String,
    pub provider_run_id: Option<String>,
    pub revision: u64,
    #[serde(default)]
    pub blocked_revision: u64,
    pub state: ExecutionState,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_action: Option<TaskOwnerAction>,
    /// The label and placeholder the agent gave its question's answer box (`chariox.events.blocked`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_reply: Option<QuestionReply>,
    /// Set in the projection of a blocked task that only a command settles; never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unblock: Option<TaskUnblock>,
    pub obligations: Vec<AgentObligation>,
    pub wait: Option<AgentWait>,
    pub last_progress_at_ms: u64,
    pub correction_used: bool,
    pub pending_prompt_id: Option<String>,
    /// A guest of the Room, or an agent of theirs, wrote in one of its turns: what goes on with it is for the guest too,
    /// so its later turns get no words of a phone call (decision 221).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub for_a_guest: bool,
}
impl AgentTaskExecution {
    /// A queued notification can give its prompt to a retained task before it starts work.
    pub fn is_unstarted_prompt_task(&self) -> bool {
        self.task_id == self.prompt_id
            && self.state == ExecutionState::Working
            && self.revision == 1
            && self.provider_run_id.is_none()
            && self.goal.is_none()
            && self.obligations.is_empty()
            && self.wait.is_none()
            && self.pending_prompt_id.is_none()
    }

    /// A goal or an obligation still needing resolution: work a later turn must not abandon. A
    /// settled obligation and a retained wait or wake prompt are only its record.
    pub fn owns_unfinished_work(&self) -> bool {
        self.goal.is_some()
            || self
                .obligations
                .iter()
                .any(AgentObligation::requires_resolution)
    }
    /// Who began stopping this turn, as recorded when the cancellation began. A path that only
    /// settles a cancellation consumes this; it never makes a new owner Stop.
    pub fn recorded_cancel_initiator(&self) -> CancelInitiator {
        if self.reason == super::supervision::AGENT_CANCELLED_REASON {
            CancelInitiator::Agent
        } else {
            CancelInitiator::Owner
        }
    }
    /// The owner stopped this turn, or the work a finished turn retained; the agent stays stopped
    /// until prompted again.
    pub fn stopped_by_owner(&self) -> bool {
        matches!(self.state, ExecutionState::Cancelled | ExecutionState::Done)
            && (self.reason == super::supervision::OWNER_CANCELLED_REASON || self.handing_over())
    }
    /// A move to a new parent takes this owner-stopped agent up once the moved team's limits are
    /// applied; until then the agent stays stopped.
    pub fn handing_over(&self) -> bool {
        self.reason == super::supervision::HANDING_OVER_REASON
    }
    /// Someone stopped this task on purpose, the owner or an agent. A task a failure cancelled
    /// carries the failure text as its reason, so it is not this.
    pub fn cancelled_on_purpose(&self) -> bool {
        self.state == ExecutionState::Cancelled
            && [
                super::supervision::OWNER_CANCELLED_REASON,
                super::supervision::AGENT_CANCELLED_REASON,
                super::supervision::DEADLINE_CANCELLED_REASON,
                super::supervision::HANDING_OVER_REASON,
                super::supervision::HANDED_OVER_REASON,
            ]
            .contains(&self.reason.as_str())
    }
}
/// Agent work as `session work` and the agent tools show it: `work_id` names it. Only the wire
/// form changes; a stored row keeps `task_id`, so a running kernel's work loads after a hot reload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentWork(pub AgentTaskExecution);
impl Serialize for AgentWork {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let row = serde_json::to_value(&self.0).map_err(serde::ser::Error::custom)?;
        work_row(row).serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for AgentWork {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let row = task_row(serde_json::Value::deserialize(deserializer)?);
        serde_json::from_value(row)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}
/// The state an agent or a client reads for a piece of work: finished work is `completed` (row 816:
/// nothing an agent reads says "done"); the store keeps `done`.
pub fn work_state(state: &ExecutionState) -> &'static str {
    match state {
        ExecutionState::Working => "working",
        ExecutionState::Waiting => "waiting",
        ExecutionState::Blocked => "blocked",
        ExecutionState::Done => "completed",
        ExecutionState::Cancelled => "cancelled",
    }
}
/// A stored state value as a client reads it, and back.
fn swap_state(value: &mut serde_json::Value, from: &str, to: &str) {
    if value.as_str() == Some(from) {
        *value = to.into();
    }
}
/// A row an agent or a client reads about one piece of work names it `work_id`, and finished work
/// `completed`.
pub fn work_row(row: serde_json::Value) -> serde_json::Value {
    let mut row = rename_row(row, ("task_id", "work_id"), work_obligation);
    if let Some(state) = row.get_mut("state") {
        swap_state(state, "done", "completed");
    }
    row
}
/// An obligation as an agent or a client reads it, in its work row or alone: `completion_work_id`
/// names the work that completes it.
pub fn work_obligation(obligation: serde_json::Value) -> serde_json::Value {
    rename_key(obligation, "completion_task_id", "completion_work_id")
}
/// The stored form of a row a client sent with work keys.
fn task_row(row: serde_json::Value) -> serde_json::Value {
    let mut row = rename_row(row, ("work_id", "task_id"), |obligation| {
        rename_key(obligation, "completion_work_id", "completion_task_id")
    });
    if let Some(state) = row.get_mut("state") {
        swap_state(state, "completed", "done");
    }
    row
}
/// A row names its work with the given keys, and each of its obligations reads as `obligation`
/// gives it.
fn rename_row(
    row: serde_json::Value,
    (id_from, id_to): (&str, &str),
    obligation: impl Fn(serde_json::Value) -> serde_json::Value,
) -> serde_json::Value {
    let mut row = rename_key(row, id_from, id_to);
    let obligations = row
        .get_mut("obligations")
        .and_then(serde_json::Value::as_array_mut);
    for each in obligations.into_iter().flatten() {
        *each = obligation(each.take());
    }
    row
}
fn rename_key(mut object: serde_json::Value, from: &str, to: &str) -> serde_json::Value {
    if let Some(fields) = object.as_object_mut() {
        if let Some(value) = fields.remove(from) {
            fields.insert(to.into(), value);
        }
    }
    object
}
/// The key an agent reads for a stored key naming a piece of work: `task_id` is `work_id`,
/// `child_task_id` is `child_work_id`, `task_state` is `work_state`; other keys are unchanged.
fn work_key(key: &str) -> Option<String> {
    let words = key.split('_').collect::<Vec<_>>();
    words.contains(&"task").then(|| {
        words
            .iter()
            .map(|word| if *word == "task" { "work" } else { word })
            .collect::<Vec<_>>()
            .join("_")
    })
}
fn rename_work_keys(fields: &mut serde_json::Map<String, serde_json::Value>) {
    let keys = fields
        .keys()
        .filter_map(|key| work_key(key).map(|renamed| (key.clone(), renamed)))
        .collect::<Vec<_>>();
    for (key, renamed) in keys {
        if let Some(value) = fields.remove(&key) {
            fields.insert(renamed, value);
        }
    }
    if let Some(state) = fields.get_mut("work_state") {
        swap_state(state, "done", "completed");
    }
}
/// An inbox event's payload as an agent reads it. Stored events keep their keys, so they load
/// after a hot reload; the kernel's own keys read work. Data a source sent below them is the
/// source's own and stays as it came.
pub fn work_payload(mut payload: serde_json::Value) -> serde_json::Value {
    fn kernel_keys(value: &mut serde_json::Value) {
        let Some(fields) = value.as_object_mut() else {
            return;
        };
        rename_work_keys(fields);
        // A source's public answer, a child's answer, its turn's outcome (answered in another turn) and an
        // outside event's value and refs are the kernel's too.
        for key in [
            "public_answer",
            "answer",
            "outcome",
            "answered_in_turn",
            "value",
            "refs",
        ] {
            if let Some(inner) = fields.get_mut(key) {
                kernel_keys(inner);
            }
        }
    }
    kernel_keys(&mut payload);
    payload
}
/// One piece of agent work in an answer or event a client reads: `work_id` names it, as in the
/// Room's `agent_work`. The stored row keeps `task_id`.
pub mod work_one {
    use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<T: Serialize, S: Serializer>(
        row: &T,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serde_json::to_value(row)
            .map(super::work_row)
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
    pub fn deserialize<'de, T: DeserializeOwned, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<T, D::Error> {
        let row = super::task_row(serde_json::Value::deserialize(deserializer)?);
        serde_json::from_value(row).map_err(serde::de::Error::custom)
    }
}
/// A work state a client reads, `completed` for finished work (`with` for `Option<ExecutionState>`).
pub mod work_state_wire {
    use super::ExecutionState;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(
        state: &Option<ExecutionState>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        state.as_ref().map(super::work_state).serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<ExecutionState>, D::Error> {
        let Some(mut state) = Option::<serde_json::Value>::deserialize(deserializer)? else {
            return Ok(None);
        };
        super::swap_state(&mut state, "completed", "done");
        serde_json::from_value(state)
            .map(Some)
            .map_err(serde::de::Error::custom)
    }
}
/// A Room's agent work and wakes as clients read them in its state: each row names its work
/// `work_id`. A stored row keeps `task_id`.
pub mod work_rows {
    use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::Arc;
    pub fn serialize<T: Serialize, S: Serializer>(
        rows: &Arc<Vec<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        rows.iter()
            .map(|row| serde_json::to_value(row).map(super::work_row))
            .collect::<Result<Vec<_>, _>>()
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
    pub fn deserialize<'de, T: DeserializeOwned, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Arc<Vec<T>>, D::Error> {
        Vec::<serde_json::Value>::deserialize(deserializer)?
            .into_iter()
            .map(|row| serde_json::from_value(super::task_row(row)))
            .collect::<Result<Vec<_>, _>>()
            .map(Arc::new)
            .map_err(serde::de::Error::custom)
    }
}
/// Who stops a running turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelInitiator {
    Owner,
    Agent,
}
impl CancelInitiator {
    pub fn cancel_task(self, task: String, owner: String, revision: u64) -> Operation {
        match self {
            Self::Owner => Operation::CancelTask {
                task,
                owner,
                revision,
            },
            Self::Agent => Operation::CancelTaskByAgent {
                task,
                owner,
                revision,
            },
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentObligation {
    pub id: String,
    pub kind: String,
    pub resource_id: Option<String>,
    #[serde(default)]
    pub completion_task_id: Option<String>,
    pub status: String,
    pub dispatch_state: String,
}
impl AgentObligation {
    pub fn requires_resolution(&self) -> bool {
        match self.status.as_str() {
            "open" | "settling" => true,
            // A rejected dispatch has no admitted work to reconcile.
            "failed" => self.dispatch_state != "rejected",
            _ => false,
        }
    }

    /// Work still running. Once an obligation has an outcome (reply arrived, cancelled, child
    /// deleted) that outcome reaches the agent by itself.
    pub fn needs_live_source(&self) -> bool {
        self.status == "open"
    }

    /// Work the turn that started it may leave running: a watched process, a job, a terminal watch,
    /// a timer, a background command the kernel adopted or a delegate stays supervised after the turn ends and wakes the agent when it ends.
    /// So does a person's card (row 1216).
    pub fn outlives_turn(&self) -> bool {
        self.status == "open"
            && (self.is_person_card()
                || matches!(
                    self.kind.as_str(),
                    "process" | "job" | "terminal" | "delegate" | "timer" | "adopted_process"
                ))
    }

    /// Watched work whose end the agent hears of in a turn of its own when the turn that started it
    /// is over: that turn's task may have ended Done or, after two invalid ends, Blocked. A
    /// delegate's end arrives as `child_finished`.
    pub fn reports_after_turn(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "process" | "job" | "terminal" | "adopted_process" | "timer"
        )
    }

    /// The agent or the person asked to stop this work, whether or not it has ended yet.
    pub fn stop_requested(&self) -> bool {
        self.status == "cancelled" || self.dispatch_state == "cancel_requested"
    }

    /// A card that waits for the person (row 1216): it stays open until the person answers, it
    /// expires, or its asker withdraws it or is removed. Ending, stopping or cancelling the work
    /// that raised it does not close it; its answer wakes the agent.
    pub fn is_person_card(&self) -> bool {
        matches!(self.kind.as_str(), "interaction" | "owner_wait")
    }

    pub fn tracks_workflow_run(&self) -> bool {
        matches!(self.kind.as_str(), "workflow" | "workflow_run")
    }
    pub fn completion_source(&self) -> Option<&str> {
        self.completion_task_id
            .as_deref()
            .or(self.resource_id.as_deref())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentWait {
    pub registration_ids: Vec<String>,
    /// Every wait has one: its own, or `DEFAULT_WAIT_TIMEOUT_MS` after it started.
    pub deadline_ms: Option<u64>,
    pub started_at_ms: u64,
    pub inbox_cursor: u64,
    #[serde(default)]
    pub last_checked_at_ms: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub id: String,
    pub task_id: String,
    pub source_id: String,
    pub obligation_id: Option<String>,
    #[serde(default)]
    pub source_cursor: u64,
    pub live: bool,
    /// The source is an agent that is neither above nor below the subscriber: its end
    /// arrives as `peer_event`, never as an obligation receipt.
    #[serde(default)]
    pub peer: bool,
}
/// What a claimed publication tells the finished task's parent, kept with the claim until the
/// parent was told: a telling cut short is told again with the same words.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PublicationDelivery {
    pub failure: Option<crate::provider::TurnOutcome>,
    pub public_answer: Option<serde_json::Value>,
}
/// A worker task whose end a blocking call returned, and the Room of its claimed publication.
#[derive(Debug, Clone)]
pub struct ReturnedWorkerTask {
    pub task: String,
    pub task_room: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxEvent {
    pub sequence: u64,
    pub room_id: String,
    pub agent_id: String,
    pub source_id: String,
    pub occurrence_id: String,
    pub kind: String,
    pub payload: serde_json::Value,
    pub urgent: bool,
    pub reply_requested: bool,
    pub state: String,
    pub prompt_id: Option<String>,
    pub target_prompt_id: Option<String>,
    pub provider_run_id: Option<String>,
    #[serde(default)]
    pub arrived_at_ms: Option<u64>,
    pub attempted_at_ms: Option<u64>,
    pub submit_epoch: Option<u64>,
    /// When the owner last sent this delivery again; it keeps a leased resend's prompt id fresh.
    pub resumed_at_ms: Option<u64>,
}
impl InboxEvent {
    /// A passive notice (like `message_waiting`) stays visible in the inbox and rides along on the
    /// agent's next real turn, without ever waking an idle agent on its own.
    pub fn quiet_notice(&self) -> bool {
        self.kind == super::MESSAGE_WAITING
    }

    /// The transport prompt id of this event's next attempt. The worker fences a rejected leased
    /// prompt id, so each leased attempt after a proven rejection uses a fresh id; transport
    /// retries and receipt reconciliation within one attempt keep the same id.
    pub fn transport_prompt_id(&self, leased: bool) -> String {
        match self
            .attempted_at_ms
            .or(self.resumed_at_ms)
            .filter(|_| leased)
        {
            Some(previous) => format!("agent-event-{}-{}-{previous}", self.agent_id, self.sequence),
            None => format!("agent-event-{}-{}", self.agent_id, self.sequence),
        }
    }
    /// A fire its timer's cancel retired after the fire was admitted to a turn: it starts no
    /// turn and no turn reads it (row 619).
    pub fn is_retired_fire(&self) -> bool {
        self.kind == "timer_fired" && self.payload[super::wakes::TIMER_CANCELLED] == true
    }
    /// The outcome of a source the recipient waited on: the receipt of a source or a child's `child_finished`.
    pub fn is_source_outcome(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "source_completed" | "source_lost" | "child_finished" | "peer_event"
        )
    }
    /// A process output match its watched process's cancel retired after the match was admitted to
    /// a turn: it starts no turn if handed back to the queue.
    pub fn is_retired_process_match(&self) -> bool {
        self.kind == "process_output_matched"
            && self.payload[super::wakes::PROCESS_CANCELLED] == true
    }
    /// The outcome is about this obligation source (a child's task id also names its `child_finished`).
    pub fn reports_source(&self, source: &str) -> bool {
        self.source_id == source
            || (self.kind == "child_finished"
                && self.payload["child_task_id"].as_str() == Some(source))
    }
    /// A loss or ended child limit needs handling, not only a transport receipt.
    pub fn needs_handling(&self) -> bool {
        self.is_loss() || self.kind == "child_time_limit_ended"
    }
    /// The source did not finish its work.
    pub fn is_loss(&self) -> bool {
        self.kind == "source_lost"
            || (self.kind == "peer_event" && self.payload["success"].as_bool() == Some(false))
            || (self.kind == "child_finished" && self.payload["success"].as_bool() == Some(false))
    }
    /// Whether this event carries a timer wake (recurring `timer_fired`, one-shot timer completion,
    /// or payload tagged as a timer).
    pub fn is_timer_event(&self) -> bool {
        self.kind == "timer_fired"
            || self.payload["kind"].as_str() == Some("timer")
            || self.payload["public_answer"]["kind"].as_str() == Some("timer")
    }
    /// Whether this event names one or more owning tasks, none of which is `reader.task`,
    /// and was not delivered to `reader.prompt`.
    pub fn belongs_to_other_task(&self, reader: &InboxReader) -> bool {
        if self.prompt_id.as_deref() == Some(reader.prompt.as_str())
            || self.target_prompt_id.as_deref() == Some(reader.prompt.as_str())
        {
            return false;
        }
        let mut names_any = false;
        if let Some(id) = self.payload["task_id"].as_str() {
            names_any = true;
            if id == reader.task {
                return false;
            }
        }
        if let Some(ids) = self.payload["task_ids"].as_array() {
            for id in ids.iter().filter_map(serde_json::Value::as_str) {
                names_any = true;
                if id == reader.task {
                    return false;
                }
            }
        }
        names_any
    }
}
/// MP-08 / MP-09 / MP-10 / MP-11 A03: one kernel-owned wake source: the
/// kernel timer, a watched process, or a source owned by a wake driver. It is
/// a task obligation plus a live registration; its receipts record when the
/// last occurrence fired, was delivered and acknowledged. The ledger does not
/// know what a driver `kind` does: its driver renders `summary` and owns
/// `detail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentWake {
    pub id: String,
    pub task_id: String,
    pub room_id: String,
    pub agent_id: String,
    pub registration_id: String,
    /// `timer`, `process`, or the kind of the driver that owns the source.
    pub kind: String,
    pub label: String,
    /// `scheduled`, `starting`, `running`, `cancelling`, `fired`, `exited`, `lost` or `cancelled`.
    pub state: String,
    pub created_at_ms: u64,
    /// Proof of life: the scheduler (timer), supervisor (process) or driver
    /// confirmed the source is live.
    pub verified_at_ms: Option<u64>,
    pub next_due_ms: Option<u64>,
    pub interval_ms: Option<u64>,
    pub command: Vec<String>,
    pub match_text: Option<String>,
    pub matched_at_ms: Option<u64>,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    /// One redacted line for clients, rendered by the driver.
    #[serde(default)]
    pub summary: String,
    /// Driver-owned, redacted before storage; the ledger never interprets it.
    #[serde(default)]
    pub detail: serde_json::Value,
    pub fire_count: u64,
    pub missed_fires: u64,
    pub last_fired_at_ms: Option<u64>,
    pub last_sequence: Option<u64>,
    pub last_delivery: Option<String>,
    pub last_delivered_at_ms: Option<u64>,
    pub last_acknowledged_at_ms: Option<u64>,
    pub alerted_sequence: Option<u64>,
}

/// How a driver reports the end of its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeEnd {
    Succeeded,
    #[allow(dead_code, reason = "reported by the terminal driver")]
    Failed,
    /// The source ended and nobody can tell how: never counted as success.
    Unknown,
    /// The source can no longer be observed; it is never relaunched.
    Lost,
}
/// The task and turn an inbox tool call ran in, as the tool dispatch validated them: a reply
/// request read there settles when that turn ends.
#[derive(Clone)]
pub struct InboxReader {
    pub task: String,
    pub prompt: String,
}
#[derive(Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "operations are short-lived requests to the lifecycle writer; boxing the large ones buys nothing"
)]
pub enum Operation {
    Outside(super::outside::Mutation),
    /// The first sign-in: the tasks of these Rooms follow them to their signed-in owner.
    EnrollOwner {
        rooms: Vec<String>,
        old: String,
        new: String,
    },
    SetDeadline {
        room: String,
        agent: String,
        deadline: Option<u64>,
    },
    /// The deadline tick: a kernel that is running counts down its deadlines.
    BeatDeadlineClock {
        now: u64,
    },
    /// The worker that enforces this agent's deadline holds the shifted value.
    DeadlineRearmed {
        room: String,
        agent: String,
    },
    /// The worker refused the shifted deadline for good: the value it holds governs.
    DeadlineKeptByWorker {
        room: String,
        agent: String,
    },
    /// A kernel start gives back the time since the last beat.
    ResumeDeadlines {
        now: u64,
    },
    ReachDeadline {
        room: String,
        agent: String,
        now: u64,
        stopped: bool,
    },
    LeasedProcess(super::LeasedProcessMutation),
    WorkerStop(super::WorkerStopMutation),
    CreateLeasedWake {
        task: String,
        prompt: String,
        wake: AgentWake,
        binding: super::LeasedProcessBinding,
    },
    BeginContinuation {
        task: String,
        room: String,
        agent: String,
        prompt: String,
        run: Option<String>,
        now: u64,
    },
    PrepareCatalogContinuation {
        room: String,
        agent: String,
        prompt: String,
        run: String,
        next_prompt: String,
        now: u64,
    },
    AdoptGoal {
        owner: String,
        room: String,
        agent: String,
        run: String,
        nodes: Vec<String>,
        objective: String,
        now: u64,
    },
    TimeoutGoal {
        task: String,
        prompt: String,
        now: u64,
    },
    /// A guest wrote in the turn of this task that ends now.
    MarkForAGuest {
        task: String,
    },
    BindGoalCheckLease {
        task: String,
        prompt: String,
        lease: super::goals::CheckLease,
    },
    RetryGoalCheck {
        task: String,
        prompt: String,
        lease: super::goals::CheckLease,
        now: u64,
    },
    BeginGoalApproval {
        task: String,
        prompt: String,
        now: u64,
    },
    AnswerGoalApproval {
        task: String,
        prompt: String,
        revision: u64,
        now: u64,
    },
    BeginOwnerWait {
        task: String,
        prompt: String,
        now: u64,
    },
    EndOwnerWait {
        task: String,
        prompt: String,
        refusal: Option<String>,
        now: u64,
    },
    StartGoal {
        task: String,
        owner: String,
        objective: String,
        minutes: u32,
        now: u64,
    },
    EvaluateGoal {
        task: String,
        prompt: String,
        result: String,
        now: u64,
    },
    ControlGoal {
        task: String,
        owner: String,
        revision: u64,
        action: String,
        value: Option<String>,
        now: u64,
    },
    /// Row 1477: schedule a bounded retry of a `/goal` continuation turn after a retryable provider error.
    RetryGoalContinuation {
        task: String,
        prompt: String,
        attempt: u32,
        max_attempts: u32,
        reason: String,
        now: u64,
    },
    Begin {
        owner: String,
        room: String,
        agent: String,
        prompt: String,
        run: Option<String>,
        now: u64,
    },
    BindDelegate {
        parent_task: String,
        child_task: String,
    },
    /// The runtime admitted the initial prompt from the child's parent in another Room.
    BindCrossRoomDelegate {
        parent_task: String,
        child_task: String,
    },
    RegisterObligation {
        owner: String,
        room: String,
        agent: String,
        prompt: String,
        run: Option<String>,
        id: String,
        kind: String,
        resource: Option<String>,
        now: u64,
    },
    DispatchReceipt {
        id: String,
        accepted: bool,
        resource: Option<String>,
    },
    Subscribe {
        task: String,
        prompt: String,
        registration: Registration,
    },
    Unsubscribe {
        task: String,
        prompt: String,
        registration: String,
    },
    Yield {
        task: String,
        prompt: String,
        registrations: Vec<String>,
        cursor: u64,
        deadline: Option<u64>,
        reason: String,
        now: u64,
    },
    Block {
        task: String,
        prompt: String,
        reason: String,
    },
    DismissTaskCard {
        room: String,
        task: String,
        blocked_revision: u64,
    },
    /// An agent's own question to the owner: the card carries a reply box, not Resume.
    BlockForQuestion {
        task: String,
        prompt: String,
        reason: String,
        reply: Option<QuestionReply>,
    },
    /// An agent's question through `chariox.events.blocked`. It blocks the task as
    /// `BlockForQuestion` does unless other work of the task still runs: then the task keeps
    /// working and the question waits for the runtime to open it (`working_questions`).
    AskOwner {
        task: String,
        prompt: String,
        reason: String,
        reply: Option<QuestionReply>,
    },
    /// The runtime opened a working task's question, or the task's turn is over.
    WorkingQuestionSettled {
        task: String,
    },
    /// The kernel blocks a task whose attempt was interrupted (a refused or failed
    /// dispatch, a lost run): a later turn of the agent may supersede it. An owner block
    /// (`Block`) is never superseded.
    BlockInterrupted {
        task: String,
        prompt: String,
        reason: String,
    },
    /// A provider turn failed or vanished: a plain task is cancelled, a task with
    /// ledger work is blocked for the owner.
    EndFailedTurn {
        task: String,
        prompt: String,
        reason: String,
    },
    /// A child's provider turn ended while a background call runs: its task stays Working for
    /// the provider's notification turn, and what the ended turn read settles now.
    EndHeldTurn {
        task: String,
        prompt: String,
    },
    Settle {
        room: String,
        agent: String,
        prompt: String,
        run: String,
        has_answer: bool,
        cancelled: bool,
        now: u64,
    },
    /// The first answer to a peer request of another kernel, so a retry gets the same one.
    RememberPeerRequest {
        kernel: String,
        request_id: String,
        answer: String,
    },
    /// Human-readable display label for a peer follow registration (row 3025).
    SetRegistrationLabel {
        registration_id: String,
        label: String,
    },
    /// An agent of another kernel follows `agent` of `room` here; an older generation of the
    /// same subscription changes nothing.
    FollowPeer {
        kernel: String,
        owner: String,
        subscription: String,
        room: String,
        agent: String,
        generation: u64,
        /// The follow came with the spawn that created `agent` for that kernel's agent.
        creator: bool,
    },
    /// Ends a follow, only for the kernel that holds it and never with an older generation.
    UnfollowPeer {
        kernel: String,
        subscription: String,
        generation: u64,
    },
    /// A followed agent or its room is gone: its followers on other kernels hear `source_lost`.
    PeerSourceLost {
        room: String,
        agent: String,
        now: u64,
    },
    PeerOutboxDelivered {
        delivery: String,
    },
    /// A room agent created a peer in another room.
    RecordCreatedPeer {
        peer: super::created_peers::CreatedPeer,
    },
    /// The peer of a creator that ended is deleted, or was already gone.
    ReleaseCreatedPeer {
        peer: super::created_peers::CreatedPeer,
    },
    /// Another attempt after a failed delivery.
    PeerOutboxRetry {
        delivery: String,
        at: u64,
    },
    /// An event without a sender turn on this kernel, such as a message from a peer on
    /// another kernel; de-duplicated on (room, agent, source, occurrence).
    Occur(InboxEvent),
    WithdrawReply {
        room: String,
        agent: String,
        sequence: u64,
        now: u64,
    },
    BindReplyRepeat {
        room: String,
        agent: String,
        original_task: String,
        repeat_task: String,
    },
    Send {
        task: String,
        prompt: String,
        event: InboxEvent,
    },
    Attempt {
        room: String,
        agent: String,
        sequence: u64,
        prompt: String,
        target: Option<String>,
        run: Option<String>,
        now: u64,
        /// A04: an elevated task whose correlated wakes pass deferred events.
        work: Option<String>,
        /// Last sequence the wake covers. Every other pending row up to it
        /// that the wake may deliver joins the lead row's prompt and receipt.
        through: u64,
    },
    /// Non-failing delivery admission used by concurrent runtime callers: returns a typed
    /// `Outcome::Attempt` when another caller already admitted the row or an earlier row must
    /// settle first, instead of turning contention into an error.
    TryAttempt {
        room: String,
        agent: String,
        sequence: u64,
        prompt: String,
        target: Option<String>,
        run: Option<String>,
        now: u64,
        work: Option<String>,
        through: u64,
    },
    Expire {
        room: String,
        agent: String,
        sequence: u64,
    },
    /// An inbox read returned these rows to the agent: only shown rows can be acknowledged through a range.
    MarkShown {
        room: String,
        agent: String,
        sequences: Vec<u64>,
        reader: Option<InboxReader>,
    },
    /// The explicit inbox tool successfully returned these rows to their recipient.
    MarkRead {
        room: String,
        agent: String,
        sequences: Vec<u64>,
        reader: Option<InboxReader>,
    },
    Defer {
        room: String,
        agent: String,
        sequence: u64,
        now: u64,
    },
    /// Marks a delayed urgent message so the sender receives a `message_delivered` notice once the
    /// recipient accepts or reads it (or immediately if it already arrived in the meantime).
    MarkDeliveryNotice {
        room: String,
        agent: String,
        sequence: u64,
    },
    /// Reports once to a delayed urgent message's sender that the message is still waiting after
    /// an in-flight delivery attempt settled without delivering, along with the plain reason why.
    NotifyMessageWaiting {
        room: String,
        agent: String,
        sequence: u64,
        reason: String,
        now: u64,
    },
    /// Tells local senders once when a recipient was stopped, deleted, archived, or its Room was
    /// deleted before their delayed urgent messages were taken.
    NotifyUndeliveredMessages {
        room: String,
        agent: Option<String>,
        recipient_name: Option<String>,
        reason: UndeliveredMessageReason,
        now: u64,
    },
    /// Persists or clears the Antigravity steer hook directory for `(room, agent)` so cold
    /// restart recovery can reconcile `taken/` and `continuation/` receipts without a live run.
    SetSteerHookDir {
        room: String,
        agent: String,
        dir: Option<String>,
    },
    /// The person sends a queued message now: it becomes urgent, so it starts its recipient's
    /// turn or steers the running one.
    ReleaseQueuedMessage {
        room: String,
        agent: String,
        sequence: u64,
    },
    /// The person cancels a queued message: it is never delivered, and a sender that asked for a
    /// reply is told the message was lost.
    CancelQueuedMessage {
        room: String,
        agent: String,
        sequence: u64,
        now: u64,
    },
    // Internal writer command, not a serialized client protocol shape.
    BindSubmission {
        room: String,
        agent: String,
        sequence: u64,
        prompt: String,
        target: Option<String>,
        run: String,
        submit_epoch: u64,
        now: u64,
        /// The bind comes before any provider I/O (the local send boundary), so a prompt its
        /// timers' cancels emptied is withdrawn here, and their retired fires are cut out of a
        /// batch that also carries live rows. A leased worker's receipt binds an attempt
        /// the worker already sent.
        before_send: bool,
    },
    /// The send boundary of a leased agent's prompt: the home is about to relay it to the
    /// worker. A prompt its timers' cancels emptied is withdrawn, and retired fires are cut out of
    /// a batch with live rows, as at the local bind.
    WithdrawRetiredSend {
        room: String,
        agent: String,
        sequence: u64,
        prompt: String,
    },
    Receipt {
        room: String,
        agent: String,
        sequence: u64,
        state: String,
        now: u64,
    },
    /// Restart recovery ends a startup prompt whose delivery was never confirmed accepted:
    /// message rows fail (notifying senders), while non-message wakes recover to pending so
    /// resumed tasks' obligations remain open and settleable after owner Resume.
    SettleInterruptedDelivery {
        room: String,
        agent: String,
        sequence: u64,
        detail: Option<String>,
        now: u64,
    },
    /// The agent could not start for this delivery: it is pending again, with the attempt, the
    /// error and the time of the next try kept.
    StartFailed {
        room: String,
        agent: String,
        sequence: u64,
        error: String,
        /// The start waits on a person (a locked Vault): it is tried again soon and spends no
        /// attempt, because the person may be away for hours.
        waits_on_owner: bool,
        now: u64,
    },
    Ack {
        room: String,
        agent: String,
        sequence: u64,
        handled: bool,
        now: u64,
        reader: Option<InboxReader>,
    },
    /// Acknowledge each event in one transaction, so a batch waits for the writer once.
    AckEach {
        room: String,
        agent: String,
        sequences: Vec<u64>,
        handled: bool,
        now: u64,
        reader: Option<InboxReader>,
    },
    Progress {
        task: String,
        prompt: String,
        receipt: String,
        now: u64,
    },
    DelegateUnavailable {
        room: String,
        agent: String,
        reason: DelegateGoneReason,
        now: u64,
    },
    /// A deleted agent that was never given work: its parents' spawn
    /// obligations on it end without a failure.
    ReleaseSpawn {
        room: String,
        source: String,
    },
    /// The owner moved a delegate under another parent: the old parent's tasks, in whichever
    /// room they are, give up their claim on its work, which now belongs to the new parent.
    /// The move is recorded for the delegate's spawn receipt.
    ReleaseMovedDelegate {
        parent: String,
        delegate: String,
    },
    /// The spawn receipt: `delegate` took up `parent`'s delegate obligation `obligation`.
    /// When the owner moved the delegate before that, the move found no claim to end; any such
    /// move, even back to `parent`, ended the delegation the spawn began, so the claim ends in
    /// the same transaction that accepts it and Stop on `parent` never sees it accepted.
    SpawnReceipt {
        parent: String,
        delegate: String,
        obligation: String,
    },
    /// A blocking call returned its aggregate to its caller: the one receipt of every worker end
    /// in it. Each worker's receipt, its claimed publication (left pending while the call held
    /// the end) and the inbox events of those ends (`handled`) commit in one step, so a stop or
    /// a failure before it leaves every end to be told.
    WorkerResultsReturned {
        room: String,
        parent: String,
        returned: Vec<ReturnedWorkerTask>,
        handled: Vec<u64>,
        now: u64,
    },
    /// A path publishing a finished task claims the telling of its parent; the first claim stays.
    /// The claim keeps what the parent is told until it reached the parent (`TaskPublished`),
    /// so a claim whose telling was cut short is told again from it.
    ClaimTaskPublication {
        room: String,
        task: String,
        delivery: serde_json::Value,
        /// The `SourceOutcome` that records the task's own terminal outcome, committed in the
        /// same step: a kernel stop between the two would leave a task recorded as finished
        /// whose parent no path tells.
        terminal: Option<Box<Operation>>,
    },
    /// The claimed publication reached the parent: its blocking call took the end (`event`
    /// none), or `event` enters the parent's inbox in the same step.
    TaskPublished {
        room: String,
        task: String,
        event: Option<InboxEvent>,
    },
    SourceOutcome {
        public_answer: Option<serde_json::Value>,
        room: String,
        source: String,
        occurrence: String,
        success: bool,
        now: u64,
    },
    /// A followed agent's turn ended while it still holds other unfinished tasks,
    /// left background work running, or parked in a wait/block. Reports only to
    /// live peer followers without settling non-peer delegate obligations.
    PeerTurnEnded {
        public_answer: Option<serde_json::Value>,
        room: String,
        agent: String,
        occurrence: String,
        success: bool,
        now: u64,
    },
    Sweep {
        now: u64,
        busy_recipients: Vec<(String, String)>,
        /// A local cold start paused at a typed Vault unlock, before any provider I/O.
        vault_wait_recipients: Vec<(String, String)>,
        /// A04: (room, agent, task) of sudo-held recipients; their unrelated
        /// events wait for the window to end like busy refusals.
        held_work: Vec<(String, String, String)>,
    },
    CancelTask {
        task: String,
        owner: String,
        revision: u64,
    },
    /// [`Operation::CancelTask`] for a cancel an agent (a peer, or a parent) issues: it ends the
    /// task, not the agent, so later messages still run.
    CancelTaskByAgent {
        task: String,
        owner: String,
        revision: u64,
    },
    /// The agent the owner stopped is placed under a new parent. Saved with the parent edge, so
    /// a retry of a move that failed later still takes the agent up. Answers the task.
    HandOverOwnerStop {
        task: String,
        revision: u64,
    },
    /// The agent handed over became a root before the move finished: nobody takes it up, so
    /// the handover ends and the owner's Stop stays. Only at the revision the placement saw.
    KeepOwnerStop {
        task: String,
        revision: u64,
    },
    /// The agent handed over got the new parent's limits; the parent takes it up as the owner's
    /// next prompt would: its messages run again. Only the handover the move saved, at the
    /// revision it saved: a later Stop stands.
    LiftOwnerStop {
        task: String,
        revision: u64,
    },
    /// Records who is stopping a running turn whose task settles as cancelled later. The owner's
    /// Stop always wins; an agent's cancel never overwrites it.
    NoteTurnCancel {
        task: String,
        initiator: CancelInitiator,
    },
    /// Rolls back an admission whose prompt submission was rejected.
    Withdraw {
        task: String,
    },
    /// Private kernel lineage; not a serialized client contract.
    ReconcileFailedWorkflow {
        owner_id: String,
        room: String,
        run: String,
    },
    BindWorkflow {
        task: String,
        prompt: String,
        run: String,
        node: String,
    },
    /// A later turn of the agent (`later_prompt`) supersedes its interrupted task; never
    /// cancels open work, resources or delivery receipts.
    RetireRestartFailure {
        task: String,
        revision: u64,
        later_prompt: String,
        now: u64,
    },
    /// Consume the exact task question and enqueue its answer before returning to the owner.
    AnswerTaskQuestion {
        room: String,
        task: String,
        revision: u64,
        reply: Option<String>,
        now: u64,
    },
    /// Resumes or cancels a blocked task. `initiator` says who cancels: an agent's cancel (a
    /// parent stopping its blocked child) ends the task, not the agent, so its later messages
    /// run; the owner's ends both until the owner prompts it again.
    OwnerResponse {
        task: String,
        revision: u64,
        resume: bool,
        initiator: CancelInitiator,
        now: u64,
    },
    /// A kernel timer or watched process: the ledger sets its first state.
    CreateWake {
        task: String,
        prompt: String,
        wake: AgentWake,
    },
    /// Obligation, live registration and wake record in one transaction. The
    /// driver sets the first state: `scheduled` (time-driven) or `starting`
    /// (confirmed by a driver receipt).
    ArmWake {
        task: String,
        prompt: String,
        wake: Box<AgentWake>,
    },
    /// Timer driver: proof of life for every scheduled timer.
    VerifyWakes {
        now: u64,
    },
    /// Timer driver: fires every due timer.
    FireWakes {
        now: u64,
    },
    /// A driver confirms its `starting` source is live.
    WakeVerified {
        id: String,
        now: u64,
    },
    /// A driver reports an occurrence of its source, de-duplicated on
    /// (wake, occurrence). `end` also settles the wake's obligation.
    WakeOccurred {
        id: String,
        occurrence: String,
        kind: String,
        payload: serde_json::Value,
        /// The driver's one-line rendering of the source after this occurrence.
        summary: Option<String>,
        end: Option<WakeEnd>,
        now: u64,
    },
    ProcessStarted {
        id: String,
        pid: u32,
        now: u64,
    },
    ProcessMatched {
        id: String,
        line: String,
        now: u64,
    },
    /// `exit_code: None` records a lost process; it is never relaunched.
    ProcessExited {
        id: String,
        exit_code: Option<i32>,
        tail: String,
        now: u64,
    },
    /// Watched process exceeded its configured deadline and was terminated.
    ProcessTimedOut {
        id: String,
        exit_code: Option<i32>,
        tail: String,
        now: u64,
    },
    /// The owner ends one wake of a waiting task (a timer, a watched process, any driver source)
    /// without a running provider turn. A process comes back `cancelling`: it settles on its exit.
    CancelOwnerWake {
        id: String,
        room: String,
        owner: String,
    },
    /// The owner ends one follow of a peer agent that a task registered. The task is woken, as by
    /// the agent's own unsubscribe, to learn the follow is gone.
    EndOwnerFollow {
        registration: String,
        room: String,
        owner: String,
    },
    /// The owner ends the wait a task is in without waking it: its sources stop, nothing is
    /// delivered, and the task is done. Wakes that need a physical stop come back as `Wakes`.
    CancelOwnerWait {
        task: String,
        room: String,
        owner: String,
        started_at_ms: u64,
    },
    /// `prompt: Some` is the owning agent's turn; `None` settles a cancelled
    /// task. `pending` means the driver must still stop the source physically
    /// and will report the end; a watched process always settles on its exit.
    CancelWake {
        id: String,
        task: String,
        prompt: Option<String>,
        pending: bool,
    },
    /// Row 868: the kernel ends a wake whose purpose is gone (a declared wait once the agent's
    /// next turn started; a command whose provider woke the agent for it itself). It settles like
    /// the agent's own cancellation: its receipt is handled and nothing wakes.
    SettleSupersededWake {
        id: String,
    },
    WakeAlerted {
        id: String,
        sequence: u64,
    },
    /// Kernel teardown of a Room (`agent: None`) or agent, without owner
    /// authority: cancels its unfinished tasks, settles its scheduled wakes
    /// (processes and other driver sources on their reported end) and expires
    /// its unresolved deliveries. When `deadline` is true, unfinished tasks
    /// record the kernel deadline reason instead of Room/agent removal.
    RetireWakes {
        room: String,
        agent: Option<String>,
        now: u64,
        deadline: bool,
    },
}
/// What the send boundary's cut undid of a batch's admission (row 619), rebuilt from the rows
/// the cut wrote (`agent_prompt_cut`).
#[derive(Debug)]
pub struct CutBatch {
    /// The tasks the batch had resumed that no row it keeps wakes, as they are now: they waited
    /// again at the cut.
    pub released: Vec<AgentTaskExecution>,
    /// The rows the batch carried when it was admitted, cut ones included: one of them ended
    /// the wait of each released task.
    pub admitted: Vec<InboxEvent>,
}

/// Typed result of `Operation::TryAttempt`, separating a newly admitted delivery from a
/// concurrent admission race so runtime callers never surface contention as a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptOutcome {
    Admitted(InboxEvent),
    /// Another caller already moved this row out of `pending`.
    AlreadyAdmitted(InboxEvent),
    /// Another row for this recipient must settle first (`in_flight` is true when an earlier
    /// delivery is currently `submitting` or `uncertain`).
    EarlierMustSettle {
        in_flight: bool,
    },
    /// An owner Resume/correction continuation owns the next turn for this task.
    ContinuationPending,
}

#[derive(Debug)]
pub enum Outcome {
    Deadline(Option<crate::local::AgentDeadline>),
    LeasedProcess(Option<super::LeasedProcessReceipt>),
    Task(AgentTaskExecution),
    Event(InboxEvent),
    Events(Vec<InboxEvent>),
    Attempt(AttemptOutcome),
    /// A failed start settled the lead and any siblings sharing its prompt; `failure` is the
    /// highest-attempt start failure among rows that returned to `pending` (none if every row
    /// retired).
    StartFailed {
        events: Vec<InboxEvent>,
        failure: Option<super::start_failures::StartFailure>,
    },
    /// The send boundary cut fires their timers' cancels retired out of a prompt's batch and
    /// bound nothing: the prompt is sent again, rendered from the rows it still carries.
    Cut,
    Settled {
        task: AgentTaskExecution,
        correction: bool,
    },
    Swept(Vec<AgentTaskExecution>),
    Wakes(Vec<AgentWake>),
    /// The wakes an owner's cancel ended, and whether the runtime should record a passive
    /// `work_cancelled` notice for the agent's next turn (`true` whenever the cancel settled in
    /// this transaction; `false` while a physical process/job waits for supervisor exit).
    OwnerCancelled {
        wakes: Vec<AgentWake>,
        notice: bool,
    },
    /// Exact result of `Operation::EndOwnerFollow`: `ended` is `true` iff this transaction ended
    /// a live registration, and `closed` is `true` iff it closed the waiting task quietly.
    OwnerFollowEnded {
        task: AgentTaskExecution,
        ended: bool,
        closed: bool,
    },
    PeerFollowed(super::peer_follows::PeerFollowed),
    /// Whether the link was new, or an earlier attempt of the same spawn had written it.
    CreatedPeerRecorded {
        inserted: bool,
    },
    /// The events acknowledged, those whose delivery was still unsettled,
    /// and timer events belonging to another task that a range ack skips.
    AckedEach {
        acknowledged: Vec<u64>,
        unsettled: Vec<u64>,
        other_work: Vec<u64>,
    },
    Saved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndeliveredMessageReason {
    AgentStopped,
    AgentDeleted,
    AgentArchived,
    RoomDeleted,
}

impl UndeliveredMessageReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AgentStopped => "stopped",
            Self::AgentDeleted => "deleted",
            Self::AgentArchived => "archived",
            Self::RoomDeleted => "room_deleted",
        }
    }
}
pub const REQUEST_GATE_WAITING: u8 = 0;
pub const REQUEST_GATE_RUNNING: u8 = 1;
pub const REQUEST_GATE_CANCELLED: u8 = 2;

pub struct Request {
    pub enqueued_at: std::time::Instant,
    pub operation: Operation,
    pub response: mpsc::Sender<Result<Outcome, DaemonError>>,
    /// Pre-execution cancellation gate for bounded callers (e.g. `chariox.events.ack`).
    pub gate: Option<std::sync::Arc<std::sync::atomic::AtomicU8>>,
}
impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentLifecycleRequest")
            .finish_non_exhaustive()
    }
}

// An expired automatic wake may still carry an unresolved resource outcome.
// Explicit ordinary handling can settle that exact source without replaying delivery.
pub fn unresolved_source_outcome(task: &AgentTaskExecution, event: &InboxEvent) -> bool {
    task.room_id == event.room_id
        && task.agent_id == event.agent_id
        && !matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
        && event.is_source_outcome()
        && task.obligations.iter().any(|obligation| {
            obligation
                .completion_source()
                .is_some_and(|source| event.reports_source(source))
                && matches!(obligation.status.as_str(), "settling" | "failed")
        })
}

// MP-08 / MP-09 / MP-10 / MP-11: a requested reply has an explicit terminal cause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReplyOutcome {
    DelegateGone {
        delegate_id: String,
        reason: DelegateGoneReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    NoAnswer {
        agent_id: String,
        reason: String,
    },
}
impl ReplyOutcome {
    pub fn no_answer(agent: &str) -> serde_json::Value {
        serde_json::to_value(Self::NoAnswer {
            agent_id: agent.into(),
            reason: "No answer to this request. It arrived while the agent was busy.".into(),
        })
        .expect("reply outcome is serializable")
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegateGoneReason {
    Deleted,
    FailedStart,
    AgentDeadlineReached,
    SourceLost,
    InterruptedByRestart,
}
impl DelegateGoneReason {
    pub fn answer(self, delegate: &str) -> serde_json::Value {
        self.answer_with_detail(delegate, None)
    }

    pub fn answer_with_detail(self, delegate: &str, detail: Option<&str>) -> serde_json::Value {
        serde_json::to_value(ReplyOutcome::DelegateGone {
            delegate_id: delegate.into(),
            reason: self,
            detail: detail.map(str::to_owned),
        })
        .expect("reply outcome is serializable")
    }
}

pub struct UndeliveredDelegateEnd {
    pub task: String,
    pub parent: String,
    pub answer: Option<serde_json::Value>,
}
