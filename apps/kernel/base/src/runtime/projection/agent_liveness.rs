//! What an agent waits on and how long it has been quiet, in the activity
//! other agents and clients already read. A state with no visible reason or
//! start is a limbo: every wait names its source and since when.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{AgentRuntimeActivity, AgentRuntimeStatus};
use crate::durable_state::agent_lifecycle::{
    AgentTaskExecution, AgentWake, ExecutionState, Registration,
};
use crate::runtime::process_resources::{
    SessionProcess, SessionProcessOwner, SessionProcessState, WaitReason, Waiting,
};

/// A working agent with no transcript activity for this long is flagged.
pub const STALLED_AFTER_MS: u64 = 10 * 60 * 1000;
/// Activity times are floored to this: a streaming agent would otherwise
/// change its activity (and republish it) on every token.
const ACTIVITY_RESOLUTION_MS: u64 = 10_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLiveness {
    /// The last transcript activity of the agent's provider run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<AgentWaitingOn>,
    /// Every event the agent's waiting task would wake on, oldest first: what a client lists
    /// as "Waiting on …". `waiting_on` names only the oldest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting_events: Vec<AgentWaitEvent>,
    /// Working, with no transcript activity for [`STALLED_AFTER_MS`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stalled: bool,
    /// The running children these waits name, kept so a viewer's copy can drop those the viewer
    /// may not see. Never sent: a client reads them as the waits that name them.
    #[serde(skip)]
    pub child_waits: Vec<ChildWait>,
    /// Row 868: what the person's Stop of this agent ends besides its turn, oldest first: its
    /// sub-agents, watched and adopted commands, terminals, jobs, timers and declared waits.
    /// Every client confirms a Stop with this list; empty means Stop ends nothing else.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stop_ends: Vec<AgentStopTarget>,
    /// The sub-agent each `stop_ends` item of that kind stops, so a viewer's copy keeps only those
    /// the viewer may see. Never sent.
    #[serde(skip)]
    pub stop_sub_agents: Vec<(ChildAgent, AgentStopTarget)>,
}

/// One thing a Stop of the agent ends.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AgentStopTarget {
    pub kind: AgentStopTargetKind,
    /// How the person knows it: the sub-agent's name, the command, the wait's label.
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStopTargetKind {
    SubAgent,
    Command,
    Terminal,
    Job,
    Timer,
    Declared,
    Source,
}

/// The longest wait label a list row carries.
const WAIT_LINE_LABEL_CHARS: usize = 24;

impl AgentLiveness {
    /// These waits as a viewer reads them: without the running children `visible` refuses, listed
    /// or yielded on, and named by the oldest wait left when a refused child named them.
    pub fn hide_children(&mut self, visible: impl Fn(&ChildAgent) -> bool) {
        let (shown_ends, hidden_ends): (Vec<_>, Vec<_>) = std::mem::take(&mut self.stop_sub_agents)
            .into_iter()
            .partition(|(child, _)| visible(child));
        self.stop_sub_agents = shown_ends;
        for (_, end) in hidden_ends {
            if let Some(at) = self.stop_ends.iter().position(|listed| *listed == end) {
                self.stop_ends.remove(at);
            }
        }
        let (shown, hidden): (Vec<_>, Vec<_>) = std::mem::take(&mut self.child_waits)
            .into_iter()
            .partition(|wait| visible(&wait.child));
        self.child_waits = shown;
        if hidden.is_empty() {
            return;
        }
        self.waiting_events
            .retain(|event| !hidden.iter().any(|wait| wait.event_ids.contains(&event.id)));
        let named_by_hidden = self.waiting_on.as_ref().is_some_and(|on| {
            matches!(on.kind, AgentWaitKind::Source | AgentWaitKind::SubAgent)
                && hidden.iter().any(|wait| {
                    wait.child.is_named(&on.detail) || wait.sources.contains(&on.detail)
                })
        });
        if named_by_hidden {
            self.waiting_on = self.waiting_events.first().map(|event| AgentWaitingOn {
                kind: event.kind,
                detail: event.label.clone(),
                resource: None,
                since_ms: event.since_ms,
                due_at_ms: event.due_at_ms,
            });
        }
    }

    /// The one-line wait of a list row, for example `timer: check the build`; `None` for an
    /// agent that waits on nothing. The whole wait (every source, whole command text) stays in
    /// the agent's own `liveness`.
    pub fn wait_line(&self) -> Option<String> {
        let waiting = self.waiting_on.as_ref()?;
        let text = self
            .waiting_events
            .first()
            .map_or(waiting.detail.as_str(), |event| event.label.as_str());
        let first_line = text.lines().next().unwrap_or_default();
        let mut line: String = first_line.chars().take(WAIT_LINE_LABEL_CHARS).collect();
        if waiting.kind == AgentWaitKind::Tool {
            line = format!("running {line}");
        }
        if line.is_empty() {
            line = serde_json::to_value(waiting.kind)
                .ok()
                .and_then(|kind| kind.as_str().map(str::to_owned))
                .unwrap_or_default();
        }
        if first_line.chars().count() > WAIT_LINE_LABEL_CHARS || text.trim_end().lines().count() > 1
        {
            line.push('…');
        }
        if self.waiting_events.len() > 1 {
            line.push_str(&format!(" +{}", self.waiting_events.len() - 1));
        }
        Some(line)
    }

    pub fn is_quiet(&self) -> bool {
        *self == Self::default()
    }

    /// A working agent waits on its provider until something says otherwise. One whose provider
    /// is running a tool (`running_tool`: its name and start) is running that tool, however long
    /// it takes: a long build is not a stalled provider.
    pub fn of_provider(
        status: &AgentRuntimeStatus,
        last_activity_at_ms: Option<u64>,
        turn_started_at_ms: Option<u64>,
        running_tool: Option<(String, u64)>,
        now_ms: u64,
    ) -> Self {
        if *status != AgentRuntimeStatus::Working {
            return Self::default();
        }
        // Quiet since the later of its last output and the start of this turn.
        let quiet_since = last_activity_at_ms.max(turn_started_at_ms);
        let floored = quiet_since.map(|at| at - at % ACTIVITY_RESOLUTION_MS);
        if let Some((tool, started_at_ms)) = running_tool {
            return Self {
                last_activity_at_ms: floored,
                waiting_on: Some(AgentWaitingOn {
                    kind: AgentWaitKind::Tool,
                    detail: tool,
                    resource: None,
                    since_ms: started_at_ms,
                    due_at_ms: None,
                }),
                ..Self::default()
            };
        }
        Self {
            last_activity_at_ms: floored,
            waiting_on: Some(AgentWaitingOn {
                kind: AgentWaitKind::Provider,
                detail: String::new(),
                resource: None,
                since_ms: floored.unwrap_or(now_ms),
                due_at_ms: None,
            }),
            stalled: quiet_since.is_some_and(|at| now_ms.saturating_sub(at) > STALLED_AFTER_MS),
            ..Self::default()
        }
    }

    /// Floors a provider wait whose timestamp predates `floor_ms` (for example, a cold-restarted
    /// `Running` prompt whose pre-boot `updated_at_ms` survived without a live provider run).
    pub fn floor_provider_wait(&mut self, floor_ms: u64, now_ms: u64) {
        let Some(wait) = self.waiting_on.as_mut() else {
            return;
        };
        if wait.kind != AgentWaitKind::Provider {
            return;
        }
        let floored = floor_ms - floor_ms % ACTIVITY_RESOLUTION_MS;
        if wait.since_ms <= floored {
            wait.since_ms = floored;
            self.last_activity_at_ms = Some(floored);
            self.stalled = now_ms.saturating_sub(floor_ms) > STALLED_AFTER_MS;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentWaitingOn {
    pub kind: AgentWaitKind,
    /// The command, timer or source it waits on; empty for the provider.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// What a command waits for room in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<WaitReason>,
    pub since_ms: u64,
    /// When a timer is due; absent for anything else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at_ms: Option<u64>,
}

/// One event a waiting task is registered for: an armed wake, or a source (an agent, a workflow
/// run) that has not reported yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentWaitEvent {
    /// The wake id for a wake, the registration id for any other source.
    pub id: String,
    pub kind: AgentWaitKind,
    /// What the event is, in plain words: "sub-agent sub-agent-1", "timer: check the build".
    pub label: String,
    pub since_ms: u64,
    /// When a timer is due; absent for anything else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at_ms: Option<u64>,
    /// The work that waits (`work_id`), and when its wait began: the owner ends the whole wait
    /// with these.
    #[serde(rename = "work_id")]
    pub task_id: String,
    pub wait_started_at_ms: u64,
    /// Set when the owner can end this one event alone (a wake, or the follow of a peer): the id to
    /// send with `CancelAgentWake`. A sub-agent's end and a workflow run end on their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_wake_id: Option<String>,
}

/// How a source the agent waits on is named in the pane: the agents and workflow runs of its Room.
#[derive(Debug, Clone, Default)]
pub struct SourceLabels {
    labels: BTreeMap<String, String>,
    agent_parents: BTreeMap<String, String>,
    kernel_names: BTreeMap<String, String>,
}

impl SourceLabels {
    /// A child agent reads "sub-agent <name>", any other agent "agent <name>", a run "workflow <name>".
    pub fn of_session(session: &crate::session::RuntimeSession) -> Self {
        let mut labels = BTreeMap::new();
        let mut agent_parents = BTreeMap::new();
        for agent in session.agents() {
            labels.insert(agent.id().to_owned(), agent_label(agent));
            if let Some(parent_id) = agent.parent_agent_id() {
                agent_parents.insert(agent.id().to_owned(), parent_id.to_owned());
            }
        }
        for run in session.workflow_runs() {
            let name = session
                .workflows()
                .iter()
                .find(|workflow| workflow.id() == run.workflow_id())
                .and_then(|workflow| workflow.alias())
                .unwrap_or_else(|| run.workflow_id());
            labels.insert(run.id().to_owned(), format!("workflow {name}"));
        }
        Self {
            labels,
            agent_parents,
            kernel_names: BTreeMap::new(),
        }
    }

    /// Adds other agents known on this kernel so cross-room follows name them cleanly.
    pub fn with_agents(mut self, agents: &[crate::agent::AgentInstance]) -> Self {
        for agent in agents {
            self.labels
                .entry(agent.id().to_owned())
                .or_insert_with(|| agent_label(agent));
        }
        self
    }

    /// Adds human machine display names keyed by `kernel_id` for cross-machine follows without an alias.
    pub fn with_kernel_names(mut self, kernel_names: BTreeMap<String, String>) -> Self {
        self.kernel_names = kernel_names;
        self
    }

    #[cfg(test)]
    fn from_pairs<const N: usize>(pairs: [(&str, &str); N]) -> Self {
        Self {
            labels: pairs
                .into_iter()
                .map(|(id, label)| (id.to_owned(), label.to_owned()))
                .collect(),
            agent_parents: BTreeMap::new(),
            kernel_names: BTreeMap::new(),
        }
    }

    #[cfg(test)]
    fn from_pairs_with_parents<const N: usize, const M: usize>(
        pairs: [(&str, &str); N],
        parents: [(&str, &str); M],
    ) -> Self {
        Self {
            labels: pairs
                .into_iter()
                .map(|(id, label)| (id.to_owned(), label.to_owned()))
                .collect(),
            agent_parents: parents
                .into_iter()
                .map(|(child, parent)| (child.to_owned(), parent.to_owned()))
                .collect(),
            kernel_names: BTreeMap::new(),
        }
    }

    /// Whether `source_id` is a sub-agent descendant of `ancestor_id` (not another agent's sub-agent).
    fn is_descendant_of(&self, source_id: &str, ancestor_id: &str) -> bool {
        let mut current = source_id;
        for _ in 0..64 {
            let Some(parent) = self.agent_parents.get(current) else {
                return false;
            };
            if parent == ancestor_id {
                return true;
            }
            current = parent;
        }
        false
    }

    fn of(&self, source_id: &str) -> String {
        self.labels
            .get(source_id)
            .cloned()
            .unwrap_or_else(|| format!("task {source_id}"))
    }

    fn of_peer(&self, source_id: &str) -> String {
        if let Some(label) = self.labels.get(source_id) {
            return label.clone();
        }
        let mut parts = source_id.split('/');
        if let (Some(kernel_id), Some(_room_id), Some(agent_id), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            if let Some(label) = self.labels.get(agent_id) {
                return label.clone();
            }
            if let Some(machine) = self
                .kernel_names
                .get(kernel_id)
                .map(|name| name.trim())
                .filter(|name| !name.is_empty())
            {
                return format!("an agent on {machine}");
            }
            return "another agent".to_owned();
        }
        "another agent".to_owned()
    }
}

fn registration_label(
    task: &AgentTaskExecution,
    registration: &Registration,
    registration_labels: &BTreeMap<String, String>,
    labels: &SourceLabels,
) -> String {
    if let Some(child) = task
        .obligations
        .iter()
        .find(|o| o.completion_task_id.as_deref() == Some(registration.source_id.as_str()))
        .and_then(|o| o.resource_id.as_deref())
    {
        return labels.of(child);
    }
    if let Some(stored) = registration_labels
        .get(&registration.id)
        .map(|label| label.trim())
        .filter(|label| !label.is_empty())
    {
        return stored.to_owned();
    }
    if registration.peer || registration.source_id.matches('/').count() == 2 {
        return labels.of_peer(&registration.source_id);
    }
    labels.of(&registration.source_id)
}

fn agent_label(agent: &crate::agent::AgentInstance) -> String {
    let name = agent.alias().unwrap_or_else(|| agent.agent_ref());
    let kind = if agent.parent_agent_id().is_some() {
        "sub-agent"
    } else {
        "agent"
    };
    format!("{kind} {name}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentWaitKind {
    Provider,
    /// A background command the agent yielded on.
    BackgroundCommand,
    Timer,
    /// Something the agent said it waits for that the kernel cannot see (`detail`), expected by
    /// `due_at_ms`; it ends when the agent's next turn starts.
    Declared,
    /// Another source the agent yielded on.
    Source,
    /// A sub-agent or worker the agent waits on (shown in the Agents stripe, never the Waiting row).
    SubAgent,
    /// Its command was stopped while growing into a full pool or disk.
    CommandPaused,
    /// Its command waits for room before it starts.
    CommandHeld,
    /// A decision card the agent's turn is held on: the owner's, or one an agent holds.
    Card,
    /// A tool its provider is running (`detail` names it, `since_ms` is its start).
    Tool,
}

/// The state `agent children` and the session agent inspection name for an
/// agent. Runtime activity is authoritative when present; one that yielded on a
/// job, timer or source is waiting, not idle: its `liveness.waiting_on` says on
/// what and since when.
pub fn agent_state_label(
    agent: &crate::agent::AgentInstance,
    activity: Option<&AgentRuntimeActivity>,
) -> &'static str {
    use crate::agent::AgentState;
    if let Some(activity) = activity {
        return match activity.status {
            AgentRuntimeStatus::Error => "error",
            AgentRuntimeStatus::Working => "working",
            AgentRuntimeStatus::EndedDeadline => "ended (deadline)",
            AgentRuntimeStatus::Idle if activity.liveness.waiting_on.is_some() => "waiting",
            AgentRuntimeStatus::Idle => match agent.state() {
                AgentState::Focused => "focused",
                AgentState::Idle | AgentState::Working | AgentState::Error => "idle",
            },
        };
    }
    match agent.state() {
        AgentState::Idle => "idle",
        AgentState::Working => "working",
        AgentState::Focused => "focused",
        AgentState::Error => "error",
    }
}

/// Projects authoritative runtime activity onto an [`AgentInstance`] copy for
/// read responses (`ListAgents`, `GetSessionState`, room agent summaries)
/// without modifying `last_activity_at_ms`.
pub fn apply_runtime_activity_to_agent(
    agent: &mut crate::agent::AgentInstance,
    activity: Option<&AgentRuntimeActivity>,
) {
    let Some(activity) = activity else {
        return;
    };
    let state = match activity.status {
        AgentRuntimeStatus::Working => crate::agent::AgentState::Working,
        AgentRuntimeStatus::Error => crate::agent::AgentState::Error,
        AgentRuntimeStatus::Idle | AgentRuntimeStatus::EndedDeadline => match agent.state() {
            crate::agent::AgentState::Working | crate::agent::AgentState::Error => {
                crate::agent::AgentState::Idle
            }
            state => state,
        },
    };
    agent.apply_projected_activity(state, activity.busy);
}

pub fn apply_runtime_activity_to_agents(
    agents: &mut [crate::agent::AgentInstance],
    activity: &BTreeMap<String, AgentRuntimeActivity>,
) {
    for agent in agents {
        if agent.visible_in_freeform() {
            apply_runtime_activity_to_agent(agent, activity.get(agent.id()));
        }
    }
}

/// A working agent in the health report: quiet since a time that is past the limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SilentAgentHealth {
    pub session_id: String,
    pub agent_id: String,
    pub quiet_since_ms: u64,
}

/// The agents whose turn is running and whose provider run wrote nothing for
/// longer than [`STALLED_AFTER_MS`]: what the health report flags. Quiet counts
/// from the later of the run's last output and the start of the admitted turn,
/// as the session liveness does: time in the queue is not quiet time. A prompt
/// with no admitted turn yet has not begun to be quiet.
pub fn silent_agents(
    agents: &[super::AgentRuntimeProjection],
    runs: &[crate::provider::RuntimeProviderRun],
    active_turns: &BTreeMap<String, crate::app::ActiveTurnState>,
    now_ms: u64,
) -> Vec<SilentAgentHealth> {
    agents
        .iter()
        .filter_map(|agent| {
            let prompt = agent.active_prompt.as_ref()?;
            if !matches!(
                prompt.status(),
                crate::session::PromptStatus::Running | crate::session::PromptStatus::Dispatching
            ) {
                return None;
            }
            let turn_started_at_ms =
                super::session_snapshot_projection::active_turn_for_session_agent(
                    active_turns,
                    &agent.session_id,
                    &agent.agent_id,
                )?
                .started_at_ms;
            let last_output = runs
                .iter()
                .filter(|run| run.agent_instance_id() == Some(agent.agent_id.as_str()))
                .map(crate::provider::RuntimeProviderRun::last_output_at_ms)
                .max();
            let quiet_since_ms = last_output.max(Some(turn_started_at_ms))?;
            (now_ms.saturating_sub(quiet_since_ms) > STALLED_AFTER_MS).then(|| SilentAgentHealth {
                session_id: agent.session_id.clone(),
                agent_id: agent.agent_id.clone(),
                quiet_since_ms,
            })
        })
        .collect()
}

/// Names what each agent waits on from the commands admission holds and the
/// wakes the agent yielded on. Command waits come first: they explain a
/// quiet provider.
pub fn annotate_waits(
    activity: &mut BTreeMap<String, AgentRuntimeActivity>,
    processes: &[SessionProcess],
    yielded: &YieldedSources,
    labels: &SourceLabels,
) {
    for (agent_id, activity) in activity.iter_mut() {
        // A running turn is working, whatever its children do; once it ends, the agent waits on them.
        let child_waits = child_waits(
            agent_id,
            yielded,
            activity.status != AgentRuntimeStatus::Working,
        );
        let listed = child_waits
            .iter()
            .filter_map(|wait| Some((&wait.child, wait.listed.as_deref()?)))
            .collect::<Vec<_>>();
        let children = listed.iter().map(|(child, _)| *child).collect::<Vec<_>>();
        let has_command_wait = command_wait(agent_id, processes).is_some();
        let waiting = command_wait(agent_id, processes)
            .or_else(|| yielded_wait(agent_id, yielded, labels))
            .or_else(|| {
                // Detached wakes from earlier settled turns explain why an idle agent waits;
                // while a new turn is actively Working they must not overwrite Tool/Provider waits
                // and blind stall detection (row 2820).
                detached_wait(agent_id, yielded).filter(|wait| {
                    activity.status != AgentRuntimeStatus::Working
                        || wait.kind == AgentWaitKind::Card
                })
            })
            .or_else(|| children_wait(&children));
        if let Some(waiting) = waiting {
            if waiting.kind != AgentWaitKind::Provider {
                activity.liveness.stalled = false;
            }
            activity.liveness.waiting_on = Some(waiting);
        }
        // A working agent whose sub-agents/helpers are actively running is waiting on their
        // work, not on a stalled provider.
        if activity.liveness.stalled
            && yielded
                .children
                .iter()
                .any(|child| child.parent_id == *agent_id && child.task_id.is_some())
        {
            activity.liveness.stalled = false;
        }
        if activity.status == AgentRuntimeStatus::Idle
            && (has_listed_child_wait(&child_waits) || has_command_wait)
        {
            activity.waiting = true;
            activity.unread_idle_output = false;
        }
        let mut events = yielded_events(agent_id, yielded, labels);
        events.extend(detached_events(agent_id, yielded));
        events.extend(listed.iter().map(|(child, task)| child_event(child, task)));
        events.sort_by(|a, b| a.since_ms.cmp(&b.since_ms).then_with(|| a.id.cmp(&b.id)));
        activity.liveness.waiting_events = events;
        activity.liveness.child_waits = child_waits;
        let ends = stop_end_items(agent_id, yielded, labels);
        activity.liveness.stop_sub_agents = ends
            .iter()
            .filter_map(|(child, end)| Some((child.clone()?, end.clone())))
            .collect();
        activity.liveness.stop_ends = ends.into_iter().map(|(_, end)| end).collect();
    }
}

/// What a Stop of `agent_id` ends: the open delegates of its tasks (Stop cancels them with their
/// task) and every live wake of the agent: sub-agents by their task's last progress, waits by when
/// they began. The order moves as tasks progress, so a list is compared as a set. A requester
/// reads it without the sub-agents `visible` refuses, as its copy of the agent's liveness does.
pub fn stop_ends(
    agent_id: &str,
    yielded: &YieldedSources,
    labels: &SourceLabels,
    visible: impl Fn(&ChildAgent) -> bool,
) -> Vec<AgentStopTarget> {
    stop_end_items(agent_id, yielded, labels)
        .into_iter()
        .filter(|(child, _)| child.as_ref().is_none_or(&visible))
        .map(|(_, end)| end)
        .collect()
}

/// [`stop_ends`], each sub-agent with the child it stops.
fn stop_end_items(
    agent_id: &str,
    yielded: &YieldedSources,
    labels: &SourceLabels,
) -> Vec<(Option<ChildAgent>, AgentStopTarget)> {
    let mut ends: Vec<(u64, Option<ChildAgent>, AgentStopTarget)> = Vec::new();
    for task in yielded
        .tasks
        .iter()
        .filter(|task| task.agent_id == agent_id)
    {
        for obligation in task
            .obligations
            .iter()
            .filter(|o| o.kind == "delegate" && o.needs_live_source())
        {
            let Some(child) = obligation.resource_id.as_deref() else {
                continue;
            };
            // A child the store no longer holds is seen as its parent's work only: by its owner.
            let stopped = yielded
                .children
                .iter()
                .find(|known| known.agent_id == child)
                .cloned()
                .unwrap_or_else(|| ChildAgent {
                    parent_id: agent_id.to_owned(),
                    agent_id: child.to_owned(),
                    task_id: None,
                    room_id: String::new(),
                    owner_user_id: task.owner_user_id.clone(),
                    label: child.to_owned(),
                    since_ms: 0,
                });
            ends.push((
                task.last_progress_at_ms,
                Some(stopped),
                AgentStopTarget {
                    kind: AgentStopTargetKind::SubAgent,
                    label: labels.of(child),
                },
            ));
        }
    }
    for wake in yielded.wakes.iter().filter(|wake| {
        wake.agent_id == agent_id
            && !is_person_card_wake(wake)
            && matches!(wake.state.as_str(), "scheduled" | "starting" | "running")
    }) {
        let kind = match wake.kind.as_str() {
            "process" | "adopted_process" => AgentStopTargetKind::Command,
            "terminal" => AgentStopTargetKind::Terminal,
            "job" => AgentStopTargetKind::Job,
            "timer" if wake.detail["declared"] == true => AgentStopTargetKind::Declared,
            "timer" => AgentStopTargetKind::Timer,
            _ => AgentStopTargetKind::Source,
        };
        let label = if wake.label.is_empty() {
            wake.command.join(" ")
        } else {
            wake.label.clone()
        };
        ends.push((wake.created_at_ms, None, AgentStopTarget { kind, label }));
    }
    ends.sort_by_key(|(since, _, _)| *since);
    ends.into_iter()
        .map(|(_, agent, end)| (agent, end))
        .collect()
}

/// Names the decision cards each agent's turn is held on, by the title the card shows and never
/// by its fields. A card the user holds reads "your answer on '<title>'"; one an ancestor agent
/// holds reads as that agent's. The oldest of all a wait names is `waiting_on`.
pub fn annotate_cards(
    activity: &mut BTreeMap<String, AgentRuntimeActivity>,
    session: &crate::session::RuntimeSession,
    held_by_agent: &std::collections::HashSet<String>,
) {
    for interaction in session.active_interactions() {
        let Some(agent_id) = interaction.agent_id() else {
            continue;
        };
        let Some(activity) = activity.get_mut(agent_id) else {
            continue;
        };
        let title = interaction.title().map_or_else(
            || "a decision".to_owned(),
            |title| format!("'{}'", title.trim()),
        );
        let label = if held_by_agent.contains(interaction.id()) {
            format!("the answer of the agent that holds {title}")
        } else {
            format!("your answer on {title}")
        };
        let since_ms = interaction.requested_at_ms();
        let card_id = interaction.id();
        let replaced_wake_since = activity
            .liveness
            .waiting_events
            .iter()
            .find(|event| event.kind == AgentWaitKind::Card && event.id == card_id)
            .map(|event| event.since_ms);
        if replaced_wake_since.is_some() {
            activity
                .liveness
                .waiting_events
                .retain(|event| !(event.kind == AgentWaitKind::Card && event.id == card_id));
        }
        activity.liveness.waiting_events.push(AgentWaitEvent {
            id: card_id.to_owned(),
            kind: AgentWaitKind::Card,
            label,
            since_ms,
            due_at_ms: None,
            task_id: String::new(),
            wait_started_at_ms: since_ms,
            cancel_wake_id: None,
        });
        activity
            .liveness
            .waiting_events
            .sort_by(|a, b| a.since_ms.cmp(&b.since_ms).then_with(|| a.id.cmp(&b.id)));
        let is_oldest_event = activity
            .liveness
            .waiting_events
            .first()
            .is_some_and(|first| first.kind == AgentWaitKind::Card && first.id == card_id);
        let upgrading_oldest_card_wake = replaced_wake_since.is_some() && is_oldest_event;
        if activity.liveness.waiting_on.as_ref().is_none_or(|on| {
            matches!(on.kind, AgentWaitKind::Provider | AgentWaitKind::Tool)
                || (upgrading_oldest_card_wake && on.kind == AgentWaitKind::Card)
                || since_ms < on.since_ms
        }) {
            activity.liveness.waiting_on = Some(AgentWaitingOn {
                kind: AgentWaitKind::Card,
                detail: title,
                resource: None,
                since_ms,
                due_at_ms: None,
            });
        }
        activity.liveness.stalled = false;
    }
}

/// A worker a blocked `chariox.agents.run` call waits for: `caller` is the agent whose turn made the
/// call, `name` the worker's name in it, `since_ms` when the call started waiting on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitedWorker {
    pub caller: String,
    pub worker: String,
    pub name: String,
    pub since_ms: u64,
}

/// Names the workers each agent's blocked `chariox.agents.run` call waits for. The agent's turn is
/// running, but on its workers, not on its provider or the call: each one still running is listed
/// until its end reaches the call, and the oldest of all a wait names is `waiting_on`.
pub fn annotate_worker_waits(
    activity: &mut BTreeMap<String, AgentRuntimeActivity>,
    awaited: &[AwaitedWorker],
) {
    for wait in awaited {
        let Some(activity) = activity.get_mut(&wait.caller) else {
            continue;
        };
        if activity.status == AgentRuntimeStatus::Idle {
            activity.waiting = true;
            activity.unread_idle_output = false;
        }
        let label = format!("sub-agent {}", wait.name);
        activity.liveness.waiting_events.push(AgentWaitEvent {
            id: wait.worker.clone(),
            kind: AgentWaitKind::SubAgent,
            label: label.clone(),
            since_ms: wait.since_ms,
            due_at_ms: None,
            task_id: String::new(),
            wait_started_at_ms: wait.since_ms,
            cancel_wake_id: None,
        });
        activity
            .liveness
            .waiting_events
            .sort_by(|a, b| a.since_ms.cmp(&b.since_ms).then_with(|| a.id.cmp(&b.id)));
        // A held or paused command stays the reason the person sees: the pane shows its resource
        // only while it is `waiting_on`, and the worker is still listed in `waiting_events`.
        if activity
            .liveness
            .waiting_on
            .as_ref()
            .is_none_or(|on| match on.kind {
                AgentWaitKind::CommandHeld | AgentWaitKind::CommandPaused => false,
                AgentWaitKind::Provider | AgentWaitKind::Tool => true,
                _ => wait.since_ms < on.since_ms,
            })
        {
            activity.liveness.waiting_on = Some(AgentWaitingOn {
                kind: AgentWaitKind::SubAgent,
                detail: label,
                resource: None,
                since_ms: wait.since_ms,
                due_at_ms: None,
            });
        }
        activity.liveness.stalled = false;
    }
}

/// The live wakes of an agent whose task is no longer waiting (it settled, or has a turn running): a
/// process, job, terminal or timer that outlives its turn. They are what the agent waits on while it
/// shows idle.
fn detached_wakes<'a>(
    agent_id: &'a str,
    yielded: &'a YieldedSources,
) -> impl Iterator<Item = &'a AgentWake> {
    yielded.wakes.iter().filter(move |wake| {
        wake.agent_id == agent_id
            && matches!(wake.state.as_str(), "scheduled" | "starting" | "running")
            && !yielded
                .tasks
                .iter()
                .any(|task| task.task_id == wake.task_id && task.state == ExecutionState::Waiting)
    })
}

fn is_person_card_wake(wake: &AgentWake) -> bool {
    matches!(wake.kind.as_str(), "owner_wait" | "interaction")
}

fn wake_interaction_id(wake: &AgentWake) -> Option<&str> {
    match wake.kind.as_str() {
        "owner_wait" => wake.detail["interaction_id"]
            .as_str()
            .filter(|id| !id.is_empty()),
        "interaction" => (!wake.id.is_empty()).then_some(wake.id.as_str()),
        _ => None,
    }
}

fn wake_card_title(wake: &AgentWake) -> String {
    let trimmed = wake.label.trim();
    let raw = trimmed
        .strip_suffix(": waiting for the person")
        .unwrap_or(trimmed)
        .trim();
    if raw.is_empty() {
        "a decision".to_owned()
    } else {
        format!("'{raw}'")
    }
}

fn wake_wait_kind(wake: &AgentWake) -> (AgentWaitKind, &'static str) {
    match wake.kind.as_str() {
        "process" | "adopted_process" => (AgentWaitKind::BackgroundCommand, "command"),
        "terminal" => (AgentWaitKind::BackgroundCommand, "terminal"),
        "timer" if wake.detail["declared"] == true => (AgentWaitKind::Declared, "wait"),
        "timer" => (AgentWaitKind::Timer, "timer"),
        "owner_wait" | "interaction" => (AgentWaitKind::Card, "card"),
        _ => (AgentWaitKind::Source, "event"),
    }
}

fn wake_waiting_on(wake: &AgentWake) -> AgentWaitingOn {
    if is_person_card_wake(wake) {
        return AgentWaitingOn {
            kind: AgentWaitKind::Card,
            detail: wake_card_title(wake),
            resource: None,
            since_ms: wake.created_at_ms,
            due_at_ms: None,
        };
    }
    AgentWaitingOn {
        kind: wake_wait_kind(wake).0,
        detail: if wake.command.is_empty() {
            wake.label.clone()
        } else {
            wake.command.join(" ")
        },
        resource: None,
        since_ms: wake.created_at_ms,
        due_at_ms: wake.next_due_ms.filter(|_| wake.kind == "timer"),
    }
}

fn wake_wait_event(wake: &AgentWake, task_id: String, wait_started_at_ms: u64) -> AgentWaitEvent {
    if is_person_card_wake(wake) {
        return AgentWaitEvent {
            id: wake_interaction_id(wake)
                .unwrap_or(wake.id.as_str())
                .to_owned(),
            kind: AgentWaitKind::Card,
            label: format!("your answer on {}", wake_card_title(wake)),
            since_ms: wake.created_at_ms,
            due_at_ms: None,
            task_id,
            wait_started_at_ms,
            cancel_wake_id: None,
        };
    }
    let (kind, noun) = wake_wait_kind(wake);
    let text = if wake.label.is_empty() {
        wake.command.join(" ")
    } else {
        wake.label.clone()
    };
    AgentWaitEvent {
        id: wake.id.clone(),
        kind,
        label: if text.is_empty() {
            noun.to_owned()
        } else {
            format!("{noun} {text}")
        },
        since_ms: wake.created_at_ms,
        due_at_ms: wake.next_due_ms.filter(|_| wake.kind == "timer"),
        task_id,
        wait_started_at_ms,
        cancel_wake_id: Some(wake.id.clone()),
    }
}

fn detached_wait(agent_id: &str, yielded: &YieldedSources) -> Option<AgentWaitingOn> {
    detached_wakes(agent_id, yielded)
        .map(wake_waiting_on)
        .min_by_key(|wait| wait.since_ms)
}

fn detached_events(agent_id: &str, yielded: &YieldedSources) -> Vec<AgentWaitEvent> {
    detached_wakes(agent_id, yielded)
        .map(|wake| wake_wait_event(wake, wake.task_id.clone(), wake.created_at_ms))
        .collect()
}

/// A child of an agent and the waits that name it: the registrations a waiting task of the agent
/// yielded on (their ids and sources), or, for a running one no wait lists, its own event once the
/// agent's turn has ended (`listed`: its running task).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildWait {
    pub child: ChildAgent,
    listed: Option<String>,
    event_ids: Vec<String>,
    sources: Vec<String>,
}

/// Whether `waits` contains any running child wait that marks an idle parent Waiting
/// (a running child the parent has neither explicitly yielded on nor cancelled).
pub fn has_listed_child_wait(waits: &[ChildWait]) -> bool {
    waits.iter().any(|wait| wait.listed.is_some())
}

/// Parents in `yielded` whose running children make them Waiting once their own turn has ended.
/// Single source of truth shared by `annotate_waits` (`GetSessionState`), `assistant_view`, and
/// `room_list_activity` (Row 790 / Row 2995).
pub fn parents_with_running_child_waits(yielded: &YieldedSources) -> BTreeSet<String> {
    let parents: BTreeSet<&str> = yielded
        .children
        .iter()
        .filter(|child| child.task_id.is_some())
        .map(|child| child.parent_id.as_str())
        .collect();
    parents
        .into_iter()
        .filter(|parent_id| has_listed_child_wait(&child_waits(parent_id, yielded, true)))
        .map(str::to_owned)
        .collect()
}

/// The children of `agent_id` its waits name. A registration names a child by its agent, its
/// running task, or the delegation bound to one of its tasks, so a child whose turn ended while
/// its work settles is still named. `turn_ended`: running children no wait lists are listed.
fn child_waits(agent_id: &str, yielded: &YieldedSources, turn_ended: bool) -> Vec<ChildWait> {
    let waiting = || {
        yielded
            .tasks
            .iter()
            .filter(|task| task.agent_id == agent_id && task.state == ExecutionState::Waiting)
    };
    let mut waits = yielded
        .children
        .iter()
        .filter(|child| child.parent_id == agent_id)
        .filter_map(|child| {
            let registrations = waiting()
                .flat_map(|task| {
                    let selected = task
                        .wait
                        .as_ref()
                        .map_or(&[][..], |wait| &wait.registration_ids[..]);
                    yielded.registrations.iter().filter(move |registration| {
                        registration.live
                            && registration.task_id == task.task_id
                            && selected.contains(&registration.id)
                            && names_child(task, &registration.source_id, child)
                    })
                })
                .collect::<Vec<_>>();
            let owner_stopped_waiting = yielded.tasks.iter().any(|task| {
                task.agent_id == agent_id
                    && task.obligations.iter().any(|o| {
                        o.kind == "delegate"
                            && o.status == "cancelled"
                            && (o.completion_task_id.is_some()
                                && o.completion_task_id == child.task_id
                                || o.completion_task_id.is_none()
                                    && o.resource_id.as_deref() == Some(child.agent_id.as_str())
                                    && child.since_ms <= task.last_progress_at_ms)
                    })
            }) || yielded.cancelled_delegate_waits.iter().any(|cdw| {
                cdw.parent_id == agent_id
                    && (cdw.child_task_id.is_some() && cdw.child_task_id == child.task_id
                        || cdw.child_task_id.is_none()
                            && cdw.child_agent_id.as_deref() == Some(child.agent_id.as_str())
                            && child.since_ms <= cdw.cancelled_at_ms)
            });
            let listed = child
                .task_id
                .clone()
                .filter(|_| registrations.is_empty() && turn_ended && !owner_stopped_waiting);
            if registrations.is_empty() && listed.is_none() {
                return None;
            }
            Some(ChildWait {
                child: child.clone(),
                event_ids: match &listed {
                    Some(task) => vec![task.clone()],
                    None => registrations.iter().map(|r| r.id.clone()).collect(),
                },
                sources: registrations.iter().map(|r| r.source_id.clone()).collect(),
                listed,
            })
        })
        .collect::<Vec<_>>();
    // A child the store no longer holds (its Room ended, or it was archived) is still named by the
    // delegation bound to its task until the parent's sweep settles it. Its Room is gone, so only
    // its owner reads that wait.
    for task in waiting() {
        let selected = task
            .wait
            .as_ref()
            .map_or(&[][..], |wait| &wait.registration_ids[..]);
        for registration in yielded.registrations.iter().filter(|registration| {
            registration.live
                && registration.task_id == task.task_id
                && selected.contains(&registration.id)
        }) {
            let Some(gone) = task
                .obligations
                .iter()
                .find(|o| o.completion_task_id.as_deref() == Some(registration.source_id.as_str()))
                .and_then(|o| o.resource_id.as_deref())
                .filter(|gone| !yielded.children.iter().any(|child| child.agent_id == *gone))
            else {
                continue;
            };
            waits.push(ChildWait {
                child: ChildAgent {
                    parent_id: agent_id.to_owned(),
                    agent_id: gone.to_owned(),
                    task_id: None,
                    room_id: String::new(),
                    owner_user_id: task.owner_user_id.clone(),
                    label: gone.to_owned(),
                    since_ms: 0,
                },
                listed: None,
                event_ids: vec![registration.id.clone()],
                sources: vec![registration.source_id.clone()],
            });
        }
    }
    waits
}

/// Whether `source`, a source a task of the parent is registered for, is `child`.
fn names_child(task: &AgentTaskExecution, source: &str, child: &ChildAgent) -> bool {
    source == child.agent_id
        || child.task_id.as_deref() == Some(source)
        || task.obligations.iter().any(|obligation| {
            obligation.completion_task_id.as_deref() == Some(source)
                && obligation.resource_id.as_deref() == Some(child.agent_id.as_str())
        })
}

/// Whether a yielded source registration waits on a sub-agent (delegation obligation, session sub-agent, or live child agent).
fn registration_is_sub_agent(
    task: &AgentTaskExecution,
    registration: &Registration,
    children: &[ChildAgent],
    labels: &SourceLabels,
    parent_id: &str,
) -> bool {
    registration.obligation_id.as_deref().is_some_and(|oid| {
        task.obligations
            .iter()
            .any(|o| o.id == oid && o.kind == "delegate")
    }) || task.obligations.iter().any(|o| {
        o.kind == "delegate"
            && (o.completion_task_id.as_deref() == Some(registration.source_id.as_str())
                || o.resource_id.as_deref() == Some(registration.source_id.as_str()))
    }) || labels.is_descendant_of(&registration.source_id, parent_id)
        || children.iter().any(|child| {
            child.parent_id == parent_id && names_child(task, &registration.source_id, child)
        })
}

fn children_wait(children: &[&ChildAgent]) -> Option<AgentWaitingOn> {
    children
        .iter()
        .min_by_key(|child| child.since_ms)
        .map(|child| AgentWaitingOn {
            kind: AgentWaitKind::SubAgent,
            detail: child.label.clone(),
            resource: None,
            since_ms: child.since_ms,
            due_at_ms: None,
        })
}

/// A child's end reaches its parent as `child_finished`: nothing ends this wait but the child.
fn child_event(child: &ChildAgent, task_id: &str) -> AgentWaitEvent {
    AgentWaitEvent {
        id: task_id.to_owned(),
        kind: AgentWaitKind::SubAgent,
        label: child.label.clone(),
        since_ms: child.since_ms,
        due_at_ms: None,
        task_id: String::new(),
        wait_started_at_ms: child.since_ms,
        cancel_wake_id: None,
    }
}

fn command_wait(agent_id: &str, processes: &[SessionProcess]) -> Option<AgentWaitingOn> {
    processes
        .iter()
        .filter(|row| matches!(&row.owner, SessionProcessOwner::Agent(id) if id == agent_id))
        .filter_map(|row| match &row.state {
            SessionProcessState::Paused(waiting) => Some((AgentWaitKind::CommandPaused, waiting)),
            SessionProcessState::Held(waiting) => Some((AgentWaitKind::CommandHeld, waiting)),
            SessionProcessState::Running => None,
        })
        .min_by_key(|(_, waiting)| waiting.since_ms)
        .map(|(kind, waiting)| waiting_on(kind, waiting))
}

fn waiting_on(kind: AgentWaitKind, waiting: &Waiting) -> AgentWaitingOn {
    AgentWaitingOn {
        kind,
        detail: waiting.command_line.clone(),
        resource: Some(waiting.reason),
        since_ms: waiting.since_ms,
        due_at_ms: None,
    }
}

/// The oldest thing a waiting task of the agent yielded on: a live wake
/// (background command or timer) or another source, such as a delegate, a
/// task or a workflow, that has not reported yet.
fn yielded_wait(
    agent_id: &str,
    yielded: &YieldedSources,
    labels: &SourceLabels,
) -> Option<AgentWaitingOn> {
    let YieldedSources {
        tasks,
        wakes,
        registrations,
        registration_labels,
        children,
        ..
    } = yielded;
    let waiting_tasks = tasks
        .iter()
        .filter(|task| task.agent_id == agent_id && task.state == ExecutionState::Waiting)
        .collect::<Vec<_>>();
    let live_wakes = wakes
        .iter()
        .filter(|wake| {
            wake.agent_id == agent_id
                && waiting_tasks
                    .iter()
                    .any(|task| task.task_id == wake.task_id)
        })
        .filter(|wake| matches!(wake.state.as_str(), "scheduled" | "starting" | "running"))
        .collect::<Vec<_>>();
    let wake_waits = live_wakes.iter().map(|wake| wake_waiting_on(wake));
    let source_waits = waiting_tasks.iter().flat_map(|task| {
        let wait = task.wait.as_ref();
        let live_wakes = &live_wakes;
        registrations
            .iter()
            .filter(move |registration| {
                registration.live
                    && registration.task_id == task.task_id
                    && wait.is_some_and(|wait| wait.registration_ids.contains(&registration.id))
                    && !live_wakes
                        .iter()
                        .any(|wake| wake.registration_id == registration.id)
            })
            .map(move |registration| AgentWaitingOn {
                kind: if registration_is_sub_agent(task, registration, children, labels, agent_id) {
                    AgentWaitKind::SubAgent
                } else {
                    AgentWaitKind::Source
                },
                detail: if registration.peer || registration.source_id.matches('/').count() == 2 {
                    registration_label(task, registration, registration_labels, labels)
                } else {
                    registration.source_id.clone()
                },
                resource: None,
                since_ms: wait.map_or(task.last_progress_at_ms, |wait| wait.started_at_ms),
                due_at_ms: None,
            })
    });
    wake_waits
        .chain(source_waits)
        .min_by_key(|wait| wait.since_ms)
}

/// Everything the agent's waiting task is registered for, oldest first: its live wakes, and the
/// other sources (a sub-agent, a workflow run) that have not reported yet.
fn yielded_events(
    agent_id: &str,
    yielded: &YieldedSources,
    labels: &SourceLabels,
) -> Vec<AgentWaitEvent> {
    let YieldedSources {
        tasks,
        wakes,
        registrations,
        registration_labels,
        children,
        ..
    } = yielded;
    let mut events = Vec::new();
    for task in tasks
        .iter()
        .filter(|task| task.agent_id == agent_id && task.state == ExecutionState::Waiting)
    {
        let wait_started_at_ms = task
            .wait
            .as_ref()
            .map_or(task.last_progress_at_ms, |wait| wait.started_at_ms);
        let registered = task
            .wait
            .as_ref()
            .map_or(&[][..], |wait| &wait.registration_ids[..]);
        let live_wakes = wakes
            .iter()
            .filter(|wake| wake.task_id == task.task_id)
            .filter(|wake| matches!(wake.state.as_str(), "scheduled" | "starting" | "running"))
            .collect::<Vec<_>>();
        for wake in &live_wakes {
            events.push(wake_wait_event(
                wake,
                task.task_id.clone(),
                wait_started_at_ms,
            ));
        }
        for registration in registrations.iter().filter(|registration| {
            registration.live
                && registration.task_id == task.task_id
                && registered.contains(&registration.id)
                && !live_wakes
                    .iter()
                    .any(|wake| wake.registration_id == registration.id)
        }) {
            events.push(AgentWaitEvent {
                id: registration.id.clone(),
                kind: if registration_is_sub_agent(task, registration, children, labels, agent_id) {
                    AgentWaitKind::SubAgent
                } else {
                    AgentWaitKind::Source
                },
                // A delegation binds its completion source to the child's task: its obligation names the child agent.
                label: registration_label(task, registration, registration_labels, labels),
                since_ms: wait_started_at_ms,
                due_at_ms: None,
                task_id: task.task_id.clone(),
                wait_started_at_ms,
                // Row 1256: a peer follow OR a delegated sub-agent wait can be ended alone by the
                // owner (stopping waiting on the sub-agent without stopping the sub-agent).
                cancel_wake_id: ((registration.peer && registration.obligation_id.is_none())
                    || registration.obligation_id.as_deref().is_some_and(|oid| {
                        task.obligations
                            .iter()
                            .any(|o| o.id == oid && o.kind == "delegate")
                    }))
                .then(|| registration.id.clone()),
            });
        }
    }
    events.sort_by(|a, b| a.since_ms.cmp(&b.since_ms).then_with(|| a.id.cmp(&b.id)));
    events
}

/// Row 1256: a delegated sub-agent wait explicitly cancelled by the owner via `CancelAgentWake`,
/// retained for projection even after the parent's waiting task settles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelledDelegateWait {
    pub parent_id: String,
    pub child_agent_id: Option<String>,
    pub child_task_id: Option<String>,
    pub cancelled_at_ms: u64,
}

/// What the waiting tasks of a room yielded on, and the children its agents started that still
/// run, read once for the activity of its agents.
#[derive(Default)]
pub struct YieldedSources {
    /// The waiting tasks, and the done ones whose sub-agent left work running, with only that.
    pub tasks: Vec<AgentTaskExecution>,
    pub wakes: Vec<AgentWake>,
    pub registrations: Vec<Registration>,
    pub registration_labels: BTreeMap<String, String>,
    pub children: Vec<ChildAgent>,
    pub cancelled_delegate_waits: Vec<CancelledDelegateWait>,
}

/// A sub-agent, in any Room. While its task has not ended, its end wakes its parent as
/// `child_finished`, so the parent waits on it once its own turn has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildAgent {
    pub parent_id: String,
    pub agent_id: String,
    /// Its unfinished task; `None` once its turn ended.
    pub task_id: Option<String>,
    /// The Room it lives in and its owner: who may see it, by the rule of the sub-agent tree.
    pub room_id: String,
    pub owner_user_id: String,
    /// "sub-agent <name>", as the pane names it.
    pub label: String,
    /// When the child was last given work.
    pub since_ms: u64,
}

impl ChildAgent {
    /// Whether a wait's detail names this child: by its task or agent (a wait its parent yielded
    /// on) or its label (one listed on its own).
    fn is_named(&self, name: &str) -> bool {
        self.task_id.as_deref() == Some(name) || name == self.agent_id || name == self.label
    }
}

impl YieldedSources {
    /// `sub_agents`: the sub-agents, in any Room, of the agents of `room`.
    pub fn of_room(
        store: &crate::durable_state::DurableKernelStateStore,
        room: &str,
        sub_agents: &[crate::agent::AgentInstance],
    ) -> Self {
        // Only waiting tasks yield on sources; the Room's finished turns are not read. A live wake
        // whose task has settled still names what its agent waits on.
        let mut tasks = store.agent_waiting_tasks(room).unwrap_or_default();
        let wakes = store.agent_live_wakes(room).unwrap_or_default();
        let registrations: Vec<Registration> = tasks
            .iter()
            .flat_map(|task| store.agent_registrations(&task.task_id).unwrap_or_default())
            .collect();
        let registration_ids: Vec<String> = registrations
            .iter()
            .map(|registration| registration.id.clone())
            .collect();
        let registration_labels = store
            .agent_registration_labels(&registration_ids)
            .unwrap_or_default();
        let children = child_agents(store, sub_agents);
        let mut cancelled_delegate_waits = Vec::new();
        if !sub_agents.is_empty() {
            for mut task in store
                .agent_tasks_with_cancelled_or_left_delegates(room)
                .unwrap_or_default()
            {
                cancelled_delegate_waits.extend(
                    task.obligations
                        .iter()
                        .filter(|o| o.kind == "delegate" && o.status == "cancelled")
                        .map(|o| CancelledDelegateWait {
                            parent_id: task.agent_id.clone(),
                            child_agent_id: o.resource_id.clone(),
                            child_task_id: o.completion_task_id.clone(),
                            cancelled_at_ms: task.last_progress_at_ms,
                        }),
                );
                if task.state != ExecutionState::Done {
                    continue;
                }
                // Row 777: the sub-agent's turn ended and was told; what it left running is still
                // ended by a Stop of this agent, which has to name it, also while the sub-agent
                // is busy with a later turn.
                task.obligations.retain(|o| {
                    let (Some(child), Some(delegated)) =
                        (o.resource_id.as_deref(), o.completion_task_id.as_deref())
                    else {
                        return false;
                    };
                    o.kind == "delegate"
                        && o.needs_live_source()
                        && children.iter().any(|known| {
                            known.agent_id == child && known.task_id.as_deref() != Some(delegated)
                        })
                        && store
                            .agent_task(delegated)
                            .ok()
                            .flatten()
                            .is_some_and(|ended| {
                                ended.state == ExecutionState::Done
                                    && ended
                                        .obligations
                                        .iter()
                                        .any(|left| left.outlives_turn() && !left.is_person_card())
                            })
                });
                if !task.obligations.is_empty() {
                    tasks.push(task);
                }
            }
        }
        Self {
            tasks,
            wakes,
            registrations,
            registration_labels,
            children,
            cancelled_delegate_waits,
        }
    }

    /// Builds `YieldedSources` for `parents_with_running_child_waits` from tasks already loaded
    /// into a Room snapshot, avoiding per-row database queries while preserving exact `child_waits`
    /// cancellation semantics (including >`finished_cap` cancelled delegates via the fallback).
    pub fn for_running_child_waits(
        room: &str,
        room_tasks: &[AgentTaskExecution],
        finished_cap: usize,
        sub_agents: &[crate::agent::AgentInstance],
        other_room_tasks: impl Fn(&str) -> Vec<AgentTaskExecution>,
        extra_cancelled_delegate_tasks: impl FnOnce() -> Vec<AgentTaskExecution>,
    ) -> Self {
        let mut other_rooms = BTreeMap::<&str, Vec<AgentTaskExecution>>::new();
        let mut children = Vec::new();
        for agent in sub_agents.iter().filter(|agent| !agent.archived()) {
            let Some(parent_id) = agent.parent_agent_id() else {
                continue;
            };
            let task = if agent.session_id() == room {
                room_tasks.iter().find(|task| {
                    task.agent_id == agent.id()
                        && !matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
                })
            } else {
                let tasks = other_rooms
                    .entry(agent.session_id())
                    .or_insert_with(|| other_room_tasks(agent.session_id()));
                tasks.iter().find(|task| {
                    task.agent_id == agent.id()
                        && !matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
                })
            };
            children.push(ChildAgent {
                parent_id: parent_id.to_owned(),
                agent_id: agent.id().to_owned(),
                task_id: task.map(|task| task.task_id.clone()),
                room_id: agent.session_id().to_owned(),
                owner_user_id: agent.owner_user_id().to_owned(),
                label: agent_label(agent),
                since_ms: agent
                    .last_prompt_sent_at_ms()
                    .unwrap_or_else(|| agent.created_at_ms()),
            });
        }
        let has_running_child = children.iter().any(|child| child.task_id.is_some());
        if !has_running_child {
            return Self {
                children,
                ..Self::default()
            };
        }
        let mut tasks = Vec::new();
        let mut cancelled_delegate_waits = Vec::new();
        let mut finished_count = 0usize;
        let mut push_cancelled = |task: &AgentTaskExecution| {
            cancelled_delegate_waits.extend(
                task.obligations
                    .iter()
                    .filter(|o| o.kind == "delegate" && o.status == "cancelled")
                    .map(|o| CancelledDelegateWait {
                        parent_id: task.agent_id.clone(),
                        child_agent_id: o.resource_id.clone(),
                        child_task_id: o.completion_task_id.clone(),
                        cancelled_at_ms: task.last_progress_at_ms,
                    }),
            );
        };
        for task in room_tasks {
            if task.state == ExecutionState::Waiting {
                tasks.push(task.clone());
            } else if matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled) {
                finished_count += 1;
            }
            push_cancelled(task);
        }
        if finished_count >= finished_cap {
            for task in extra_cancelled_delegate_tasks() {
                push_cancelled(&task);
            }
        }
        Self {
            tasks,
            wakes: Vec::new(),
            registrations: Vec::new(),
            registration_labels: BTreeMap::new(),
            children,
            cancelled_delegate_waits,
        }
    }
}

/// The sub-agents and their unfinished tasks, read with one query per Room they live in.
fn child_agents(
    store: &crate::durable_state::DurableKernelStateStore,
    sub_agents: &[crate::agent::AgentInstance],
) -> Vec<ChildAgent> {
    let mut unfinished = BTreeMap::<&str, Vec<AgentTaskExecution>>::new();
    let mut children = Vec::new();
    for agent in sub_agents.iter().filter(|agent| !agent.archived()) {
        let Some(parent_id) = agent.parent_agent_id() else {
            continue;
        };
        let tasks = unfinished.entry(agent.session_id()).or_insert_with(|| {
            store
                .agent_unfinished_tasks(agent.session_id(), None)
                .unwrap_or_default()
        });
        let task = tasks.iter().find(|task| task.agent_id == agent.id());
        children.push(ChildAgent {
            parent_id: parent_id.to_owned(),
            agent_id: agent.id().to_owned(),
            task_id: task.map(|task| task.task_id.clone()),
            room_id: agent.session_id().to_owned(),
            owner_user_id: agent.owner_user_id().to_owned(),
            label: agent_label(agent),
            since_ms: agent
                .last_prompt_sent_at_ms()
                .unwrap_or_else(|| agent.created_at_ms()),
        });
    }
    children
}

#[cfg(test)]
mod history_load_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::process_resources::ProcessSample;

    const MINUTE: u64 = 60 * 1000;

    fn idle_activity() -> AgentRuntimeActivity {
        serde_json::from_value(serde_json::json!({
            "status":"working","prompt_status":"running","busy":true,
            "active_prompt_count":1,"queued_prompt_count":0
        }))
        .unwrap()
    }

    fn row(agent: &str, state: SessionProcessState) -> SessionProcess {
        SessionProcess {
            remote_available: false,
            remote_refusal: None,
            estimate: None,
            placement: None,
            owner: SessionProcessOwner::Agent(agent.into()),
            process: ProcessSample {
                process_id: "p".into(),
                pid: 7,
                command: "cargo".into(),
                resident_set_bytes: 0,
                cpu_millis: 0,
                disk_io_bytes: None,
                disk_written_bytes: None,
                deleted_open_bytes: 0,
                outlived: false,
                sampled_at_ms: 0,
                age_ms: 0,
            },
            state,
        }
    }

    fn paused_since(since_ms: u64) -> SessionProcessState {
        SessionProcessState::Paused(Waiting {
            reason: WaitReason::Memory,
            position: 1,
            need_bytes: 0,
            free_bytes: 0,
            command_line: "cargo build".into(),
            cwd: None,
            since_ms,
        })
    }

    #[test]
    fn a_working_agent_waits_on_its_provider_since_its_last_activity() {
        let now = 100 * MINUTE;
        let liveness = AgentLiveness::of_provider(
            &AgentRuntimeStatus::Working,
            Some(now - 3 * MINUTE),
            None,
            None,
            now,
        );
        let waiting = liveness.waiting_on.unwrap();
        assert_eq!(waiting.kind, AgentWaitKind::Provider);
        assert_eq!(waiting.since_ms, now - 3 * MINUTE);
        assert!(!liveness.stalled);
    }

    #[test]
    fn a_working_agent_quiet_for_over_the_limit_is_flagged_and_a_new_turn_resets_it() {
        let now = 100 * MINUTE;
        let quiet = AgentLiveness::of_provider(
            &AgentRuntimeStatus::Working,
            Some(now - 11 * MINUTE),
            None,
            None,
            now,
        );
        assert!(quiet.stalled);
        // The turn started after the last output: quiet only since the turn began.
        let fresh = AgentLiveness::of_provider(
            &AgentRuntimeStatus::Working,
            Some(now - 11 * MINUTE),
            Some(now - MINUTE),
            None,
            now,
        );
        assert!(!fresh.stalled);
        assert!(
            AgentLiveness::of_provider(&AgentRuntimeStatus::Idle, Some(0), None, None, now)
                == AgentLiveness::default()
        );
    }

    #[test]
    fn an_agent_in_a_long_tool_call_is_running_that_tool_since_its_start_and_not_stalled() {
        let now = 100 * MINUTE;
        let liveness = AgentLiveness::of_provider(
            &AgentRuntimeStatus::Working,
            Some(now - 20 * MINUTE),
            None,
            Some(("Bash".into(), now - 20 * MINUTE + 1_234)),
            now,
        );
        assert!(!liveness.stalled, "a 20-minute tool call is not a stall");
        let waiting = liveness.waiting_on.as_ref().unwrap();
        assert_eq!(waiting.kind, AgentWaitKind::Tool);
        assert_eq!(waiting.detail, "Bash");
        assert_eq!(waiting.since_ms, now - 20 * MINUTE + 1_234);
        assert_eq!(liveness.wait_line().as_deref(), Some("running Bash"));
    }

    #[test]
    fn a_running_turn_without_provider_output_for_over_the_limit_is_listed_as_silent() {
        let now = 100 * MINUTE;
        let prompt = || {
            crate::session::PromptQueueItem::new(
                "p",
                "attachment",
                "agent-1",
                "work",
                crate::session::PromptStatus::Running,
            )
        };
        let agent = |id: &str| super::super::AgentRuntimeProjection {
            session_id: "room".into(),
            agent_id: id.into(),
            active_prompt: Some(prompt()),
            next_queued_prompt: None,
            queued_prompt_count: 0,
        };
        let turn = |id: &str, started: u64| {
            let mut turn = crate::app::ActiveTurnState::new(
                "room".into(),
                id.into(),
                "p".into(),
                format!("run-{id}"),
            );
            turn.started_at_ms = started;
            (turn.provider_run_id.clone(), turn)
        };
        let turns = BTreeMap::from([
            turn("agent-1", now - 20 * MINUTE),
            turn("agent-2", now - MINUTE),
        ]);
        let silent = silent_agents(
            &[agent("agent-1"), agent("agent-2"), agent("agent-3")],
            &[],
            &turns,
            now,
        );
        // agent-3 has no admitted turn: nothing has started to be quiet.
        assert_eq!(silent.len(), 1);
        assert_eq!(silent[0].agent_id, "agent-1");
        assert_eq!(silent[0].quiet_since_ms, now - 20 * MINUTE);
    }

    #[test]
    fn a_paused_command_is_what_its_agent_waits_on_with_its_start() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        let processes = [
            row("a", SessionProcessState::Running),
            row("a", paused_since(5_000)),
            row("b", paused_since(1)),
        ];
        annotate_waits(
            &mut activity,
            &processes,
            &YieldedSources::default(),
            &SourceLabels::default(),
        );
        let waiting = activity["a"].liveness.waiting_on.clone().unwrap();
        assert_eq!(waiting.kind, AgentWaitKind::CommandPaused);
        assert_eq!(waiting.resource, Some(WaitReason::Memory));
        assert_eq!(waiting.detail, "cargo build");
        assert_eq!(waiting.since_ms, 5_000);
    }

    #[test]
    fn a_held_or_paused_command_stays_the_reason_beside_an_older_worker_wait() {
        let mut activity = BTreeMap::from([
            ("a".to_string(), idle_activity()),
            ("b".to_string(), idle_activity()),
        ]);
        let held = match paused_since(5_000) {
            SessionProcessState::Paused(waiting) => SessionProcessState::Held(waiting),
            other => other,
        };
        let processes = [row("a", paused_since(5_000)), row("b", held)];
        annotate_waits(
            &mut activity,
            &processes,
            &YieldedSources::default(),
            &SourceLabels::default(),
        );
        let worker = |caller: &str| AwaitedWorker {
            caller: caller.into(),
            worker: format!("{caller}-w1"),
            name: "w1".into(),
            since_ms: 1_000,
        };
        annotate_worker_waits(&mut activity, &[worker("a"), worker("b")]);
        for (agent, kind) in [
            ("a", AgentWaitKind::CommandPaused),
            ("b", AgentWaitKind::CommandHeld),
        ] {
            let liveness = &activity[agent].liveness;
            let waiting = liveness.waiting_on.clone().unwrap();
            assert_eq!(waiting.kind, kind, "{agent}");
            assert_eq!(waiting.since_ms, 5_000, "{agent}");
            assert!(
                liveness
                    .waiting_events
                    .iter()
                    .any(|event| event.label == "sub-agent w1"),
                "{agent}: the worker is still listed"
            );
        }
    }

    fn task(agent: &str, id: &str, state: &str) -> AgentTaskExecution {
        serde_json::from_value(serde_json::json!({
            "task_id": id, "room_id": "room", "agent_id": agent, "prompt_id": "p",
            "provider_run_id": null, "revision": 1, "state": state, "reason": "",
            "obligations": [], "wait": null, "last_progress_at_ms": 0,
            "correction_used": false,
            "pending_prompt_id": null
        }))
        .unwrap()
    }

    fn wake(agent: &str, task: &str, kind: &str, state: &str, created: u64) -> AgentWake {
        serde_json::from_value(serde_json::json!({
            "id": format!("wake-{created}"), "task_id": task, "room_id": "room",
            "agent_id": agent, "registration_id": "r", "kind": kind, "label": "build",
            "state": state, "created_at_ms": created, "verified_at_ms": null,
            "next_due_ms": null, "interval_ms": null, "command": ["cargo", "build"],
            "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap()
    }

    // W8 (stallrca): a process, job or timer that outlives its turn is what its agent waits on, though
    // the task is done and the agent shows idle.
    #[test]
    fn a_live_wake_of_a_settled_task_is_what_its_agent_waits_on() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        activity.get_mut("a").unwrap().status = AgentRuntimeStatus::Idle;
        let sources = YieldedSources {
            tasks: vec![task("a", "t-done", "done"), task("b", "t-b", "waiting")],
            wakes: vec![
                wake("a", "t-done", "process", "running", 4_000),
                wake("a", "t-done", "process", "exited", 1_000),
                wake("a", "t-done", "process", "cancelling", 2_000),
                // a wake of a waiting task stays with that task's wait
                wake("b", "t-b", "process", "running", 3_000),
            ],
            registrations: Vec::new(),
            children: Vec::new(),
            ..Default::default()
        };
        annotate_waits(&mut activity, &[], &sources, &SourceLabels::default());
        let liveness = &activity["a"].liveness;
        let on = liveness.waiting_on.as_ref().unwrap();
        assert_eq!(
            (on.kind, on.since_ms),
            (AgentWaitKind::BackgroundCommand, 4_000)
        );
        assert_eq!(on.detail, "cargo build");
        assert_eq!(liveness.waiting_events.len(), 1);
        assert_eq!(liveness.waiting_events[0].label, "command build");
        assert_eq!(
            liveness.waiting_events[0].cancel_wake_id.as_deref(),
            Some("wake-4000")
        );
        // not a wait of an agent with no live wake
        let mut other = BTreeMap::from([("c".to_string(), idle_activity())]);
        annotate_waits(&mut other, &[], &sources, &SourceLabels::default());
        assert!(other["c"].liveness.waiting_on.is_none());
    }

    // Row 868: the kernel's one list of what a Stop ends: open delegates and every live wake of
    // the agent, declared waits and adopted commands included, oldest first; nothing ended.
    #[test]
    fn stop_ends_lists_every_live_thing_the_agents_stop_ends() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        let mut delegating = task("a", "t1", "done");
        delegating.last_progress_at_ms = 500;
        delegating.obligations = vec![serde_json::from_value(serde_json::json!({
            "id": "o1", "kind": "delegate", "resource_id": "child-1",
            "status": "open", "dispatch_state": "admitted"
        }))
        .unwrap()];
        let mut declared = wake("a", "t1", "timer", "scheduled", 3_000);
        declared.label = "review from Bob".into();
        declared.detail = serde_json::json!({"declared": true});
        let mut adopted = wake("a", "t1", "adopted_process", "running", 2_000);
        adopted.label = "cargo test".into();
        annotate_waits(
            &mut activity,
            &[],
            &YieldedSources {
                tasks: vec![delegating],
                wakes: vec![
                    declared,
                    adopted,
                    wake("a", "t1", "terminal", "running", 4_000),
                    wake("a", "t1", "process", "exited", 1_000),
                ],
                registrations: Vec::new(),
                children: Vec::new(),
                ..Default::default()
            },
            &SourceLabels::from_pairs([("child-1", "sub-agent builder")]),
        );
        let ends: Vec<_> = activity["a"]
            .liveness
            .stop_ends
            .iter()
            .map(|end| (end.kind, end.label.as_str()))
            .collect();
        assert_eq!(
            ends,
            vec![
                (AgentStopTargetKind::SubAgent, "sub-agent builder"),
                (AgentStopTargetKind::Command, "cargo test"),
                (AgentStopTargetKind::Declared, "review from Bob"),
                (AgentStopTargetKind::Terminal, "build"),
            ]
        );
    }

    // W2: a timer wait says when it is due.
    #[test]
    fn a_timer_wait_carries_its_due_time() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        let tasks = [task("a", "t1", "waiting")];
        let mut timer = wake("a", "t1", "timer", "scheduled", 1_000);
        timer.next_due_ms = Some(9_000);
        timer.label = "check review".into();
        annotate_waits(
            &mut activity,
            &[],
            &YieldedSources {
                tasks: tasks.to_vec(),
                wakes: vec![timer],
                registrations: Vec::new(),
                children: Vec::new(),
                ..Default::default()
            },
            &SourceLabels::default(),
        );
        let liveness = &activity["a"].liveness;
        assert_eq!(liveness.waiting_on.as_ref().unwrap().due_at_ms, Some(9_000));
        assert_eq!(liveness.waiting_events[0].due_at_ms, Some(9_000));
        assert_eq!(liveness.waiting_events[0].label, "timer check review");
    }

    #[test]
    fn an_agent_that_yielded_on_a_background_command_waits_on_it_since_it_was_armed() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        let tasks = [task("a", "t1", "waiting"), task("a", "t2", "done")];
        let wakes = [
            wake("a", "t1", "process", "running", 13_000),
            wake("a", "t1", "process", "exited", 1_000),
            wake("a", "t2", "process", "running", 2_000),
        ];
        annotate_waits(
            &mut activity,
            &[],
            &YieldedSources {
                tasks: tasks.to_vec(),
                wakes: wakes.to_vec(),
                registrations: Vec::new(),
                children: Vec::new(),
                ..Default::default()
            },
            &SourceLabels::default(),
        );
        let waiting = activity["a"].liveness.waiting_on.clone().unwrap();
        assert_eq!(waiting.kind, AgentWaitKind::BackgroundCommand);
        assert_eq!(waiting.detail, "cargo build");
        assert_eq!(waiting.since_ms, 13_000);
    }

    fn waiting_task(
        agent: &str,
        id: &str,
        registration_ids: &[&str],
        started: u64,
    ) -> AgentTaskExecution {
        let mut task = task(agent, id, "waiting");
        task.wait = Some(crate::durable_state::agent_lifecycle::AgentWait {
            registration_ids: registration_ids.iter().map(|id| id.to_string()).collect(),
            deadline_ms: Some(started + 60 * MINUTE),
            started_at_ms: started,
            inbox_cursor: 0,
            last_checked_at_ms: started,
        });
        task
    }

    fn registration(task: &str, id: &str, source: &str, live: bool) -> Registration {
        serde_json::from_value(serde_json::json!({
            "id": id, "task_id": task, "source_id": source, "obligation_id": null,
            "source_cursor": 0, "live": live, "peer": false
        }))
        .unwrap()
    }

    /// Row 790: a child the parent yielded on is listed once, by that wait; one it left running when
    /// its turn ended is listed beside it; while the parent's own turn runs it is working, not waiting.
    #[test]
    fn running_children_are_listed_once_and_only_once_the_parents_turn_ended() {
        let child = |agent: &str, since_ms| ChildAgent {
            parent_id: "a".into(),
            agent_id: agent.into(),
            task_id: Some(format!("task-{agent}")),
            room_id: "room".into(),
            owner_user_id: "owner".into(),
            label: format!("sub-agent {agent}"),
            since_ms,
        };
        let sources = YieldedSources {
            tasks: vec![waiting_task("a", "t1", &["reg-1"], 7_000)],
            wakes: Vec::new(),
            registrations: vec![registration("t1", "reg-1", "task-w1", true)],
            children: vec![child("w1", 1_000), child("w2", 2_000)],
            ..Default::default()
        };
        let labels = SourceLabels::from_pairs([("task-w1", "sub-agent w1")]);
        let labels_of = |activity: &AgentRuntimeActivity| {
            activity
                .liveness
                .waiting_events
                .iter()
                .map(|event| event.label.clone())
                .collect::<Vec<_>>()
        };

        let mut working = BTreeMap::from([("a".to_string(), idle_activity())]);
        annotate_waits(&mut working, &[], &sources, &labels);
        assert_eq!(labels_of(&working["a"]), ["sub-agent w1"]);
        assert!(!working["a"].waiting);

        let mut ended = BTreeMap::from([("a".to_string(), idle_activity())]);
        ended.get_mut("a").unwrap().status = AgentRuntimeStatus::Idle;
        annotate_waits(&mut ended, &[], &sources, &labels);
        assert_eq!(labels_of(&ended["a"]), ["sub-agent w2", "sub-agent w1"]);
        assert!(ended["a"].waiting);
        let event = &ended["a"].liveness.waiting_events[0];
        assert_eq!((event.id.as_str(), event.since_ms), ("task-w2", 2_000));
        assert_eq!(event.cancel_wake_id, None);
    }

    /// Reviewer P2 (row 790): an accepted delegate leaves a live completion registration, and the
    /// parent then yields on its timer alone. The child is in no rendered wait, so it is listed
    /// beside the timer.
    #[test]
    fn a_running_child_is_listed_beside_a_timer_the_parent_yielded_on_alone() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        activity.get_mut("a").unwrap().status = AgentRuntimeStatus::Idle;
        let mut timer = wake("a", "t1", "timer", "scheduled", 5_000);
        timer.registration_id = "reg-timer".into();
        let sources = YieldedSources {
            tasks: vec![waiting_task("a", "t1", &["reg-timer"], 5_000)],
            wakes: vec![timer],
            registrations: vec![
                registration("t1", "reg-timer", "timer", true),
                registration("t1", "reg-child", "task-w1", true),
            ],
            children: vec![ChildAgent {
                parent_id: "a".into(),
                agent_id: "w1".into(),
                task_id: Some("task-w1".into()),
                room_id: "room".into(),
                owner_user_id: "owner".into(),
                label: "sub-agent w1".into(),
                since_ms: 1_000,
            }],
            ..Default::default()
        };
        annotate_waits(&mut activity, &[], &sources, &SourceLabels::default());
        let labels = activity["a"]
            .liveness
            .waiting_events
            .iter()
            .map(|event| event.label.as_str())
            .collect::<Vec<_>>();
        assert_eq!(labels, ["sub-agent w1", "timer build"]);
        assert!(activity["a"].waiting);
    }

    /// Reviewer P1 (row 790): a parent that yielded on its child placed in a Room the viewer may
    /// not see waits on it through that registration. The viewer's copy names neither the child's
    /// task nor its agent, in `waiting_on` or in the events.
    #[test]
    fn a_hidden_child_the_parent_yielded_on_is_out_of_the_viewers_waits() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        activity.get_mut("a").unwrap().status = AgentRuntimeStatus::Idle;
        let sources = YieldedSources {
            tasks: vec![waiting_task("a", "t1", &["reg-child"], 7_000)],
            wakes: Vec::new(),
            registrations: vec![registration("t1", "reg-child", "task-w1", true)],
            children: vec![ChildAgent {
                parent_id: "a".into(),
                agent_id: "w1".into(),
                task_id: Some("task-w1".into()),
                room_id: "private".into(),
                owner_user_id: "owner".into(),
                label: "sub-agent w1".into(),
                since_ms: 1_000,
            }],
            ..Default::default()
        };
        let labels = SourceLabels::from_pairs([("task-w1", "sub-agent w1")]);
        annotate_waits(&mut activity, &[], &sources, &labels);
        let mut owners = activity["a"].liveness.clone();
        owners.hide_children(|_| true);
        assert_eq!(owners.waiting_events.len(), 1);
        assert_eq!(owners.waiting_on.as_ref().unwrap().detail, "task-w1");

        let mut viewers = activity["a"].liveness.clone();
        viewers.hide_children(|child| child.room_id != "private");
        let text = serde_json::to_string(&viewers).unwrap();
        assert!(!text.contains("w1"), "{text}");
        assert!(viewers.is_quiet(), "{viewers:?}");
    }

    /// Reviewer P1 (row 790): the parent yielded on the delegation bound to a child's task in a
    /// private Room; the child's turn has ended while its work settles, so it has no running task.
    /// The viewer's copy still names neither that task nor the child.
    #[test]
    fn a_hidden_child_whose_turn_ended_stays_out_of_the_wait_its_parent_yielded_on() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        activity.get_mut("a").unwrap().status = AgentRuntimeStatus::Idle;
        let mut task = waiting_task("a", "t1", &["reg-child"], 7_000);
        task.obligations
            .push(crate::durable_state::agent_lifecycle::AgentObligation {
                id: "delegate".into(),
                kind: "delegate".into(),
                resource_id: Some("w1".into()),
                completion_task_id: Some("old-task-w1".into()),
                status: "open".into(),
                dispatch_state: "accepted".into(),
            });
        let sources = YieldedSources {
            tasks: vec![task],
            wakes: Vec::new(),
            registrations: vec![registration("t1", "reg-child", "old-task-w1", true)],
            children: vec![ChildAgent {
                parent_id: "a".into(),
                agent_id: "w1".into(),
                task_id: None,
                room_id: "private".into(),
                owner_user_id: "owner".into(),
                label: "sub-agent w1".into(),
                since_ms: 1_000,
            }],
            ..Default::default()
        };
        annotate_waits(&mut activity, &[], &sources, &SourceLabels::default());
        let mut owners = activity["a"].liveness.clone();
        owners.hide_children(|_| true);
        assert_eq!(owners.waiting_on.as_ref().unwrap().detail, "old-task-w1");

        let mut viewers = activity["a"].liveness.clone();
        viewers.hide_children(|child| child.room_id != "private");
        let text = serde_json::to_string(&viewers).unwrap();
        assert!(!text.contains("w1"), "{text}");
        assert!(viewers.is_quiet(), "{viewers:?}");
    }

    /// Reviewer P1 (row 790): the bound child's Room ended and the store no longer holds the child,
    /// while the parent's registration still waits for the sweep to replay its result. Only the
    /// owner reads that wait; a collaborator's copy names neither the task nor the child.
    #[test]
    fn a_bound_child_gone_with_its_room_stays_out_of_a_collaborators_waits() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        activity.get_mut("a").unwrap().status = AgentRuntimeStatus::Idle;
        let mut task = waiting_task("a", "t1", &["reg-child"], 7_000);
        task.owner_user_id = "owner".into();
        task.obligations
            .push(crate::durable_state::agent_lifecycle::AgentObligation {
                id: "delegate".into(),
                kind: "delegate".into(),
                resource_id: Some("w1".into()),
                completion_task_id: Some("old-task-w1".into()),
                status: "open".into(),
                dispatch_state: "accepted".into(),
            });
        let sources = YieldedSources {
            tasks: vec![task],
            wakes: Vec::new(),
            registrations: vec![registration("t1", "reg-child", "old-task-w1", true)],
            children: Vec::new(),
            ..Default::default()
        };
        annotate_waits(&mut activity, &[], &sources, &SourceLabels::default());
        // As `sees_tree_agent` decides: the viewer's own agent, or one in this Room.
        let sees = |viewer: &'static str| {
            move |child: &ChildAgent| child.owner_user_id == viewer || child.room_id == "room"
        };
        let mut owners = activity["a"].liveness.clone();
        owners.hide_children(sees("owner"));
        assert_eq!(owners.waiting_on.as_ref().unwrap().detail, "old-task-w1");

        let mut viewers = activity["a"].liveness.clone();
        viewers.hide_children(sees("collaborator"));
        let text = serde_json::to_string(&viewers).unwrap();
        assert!(!text.contains("w1"), "{text}");
        assert!(viewers.is_quiet(), "{viewers:?}");
    }

    #[test]
    fn an_agent_that_yielded_on_a_delegate_waits_on_that_source_since_the_yield() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        let tasks = [waiting_task("a", "t1", &["reg-1", "reg-2"], 7_000)];
        let registrations = [
            registration("t1", "reg-1", "delegate-task-9", true),
            registration("t1", "reg-2", "finished-source", false),
        ];
        annotate_waits(
            &mut activity,
            &[],
            &YieldedSources {
                tasks: tasks.to_vec(),
                wakes: Vec::new(),
                registrations: registrations.to_vec(),
                children: Vec::new(),
                ..Default::default()
            },
            &SourceLabels::default(),
        );
        let waiting = activity["a"].liveness.waiting_on.clone().unwrap();
        assert_eq!(waiting.kind, AgentWaitKind::Source);
        assert_eq!(waiting.detail, "delegate-task-9");
        assert_eq!(waiting.since_ms, 7_000);
    }

    /// Reviewer P2: a parent waiting on a dispatched helper reads "sub-agent <name>", not the child's opaque task id the
    /// delegation binding rewrites the completion source to.
    #[test]
    fn a_parent_waiting_on_a_bound_delegation_names_the_child_agent() {
        use crate::durable_state::agent_lifecycle::Operation;
        let root =
            std::env::temp_dir().join(format!("chariox-waits-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&root).unwrap();
        let store =
            crate::durable_state::DurableKernelStateStore::open_owned(root.join("state.sqlite"))
                .unwrap();
        let apply = |op| store.agent_lifecycle(op).unwrap();
        let begin = |agent: &str, prompt: &str| {
            apply(Operation::Begin {
                owner: "owner".into(),
                room: "room".into(),
                agent: agent.into(),
                prompt: prompt.into(),
                run: Some("run".into()),
                now: 1,
            })
        };
        begin("parent", "p");
        apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: "parent".into(),
            prompt: "p".into(),
            run: Some("run".into()),
            id: "obligation".into(),
            kind: "delegate".into(),
            resource: Some("child".into()),
            now: 1,
        });
        apply(Operation::DispatchReceipt {
            id: "obligation".into(),
            accepted: true,
            resource: Some("child".into()),
        });
        apply(Operation::Subscribe {
            task: "p".into(),
            prompt: "p".into(),
            registration: Registration {
                id: "reg".into(),
                task_id: "p".into(),
                source_id: "child".into(),
                obligation_id: Some("obligation".into()),
                source_cursor: 0,
                live: true,
                peer: false,
            },
        });
        begin("child", "child-task");
        apply(Operation::BindDelegate {
            parent_task: "p".into(),
            child_task: "child-task".into(),
        });
        apply(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: vec!["reg".into()],
            cursor: 0,
            deadline: Some(60_000),
            reason: "child result".into(),
            now: 2,
        });
        apply(Operation::Settle {
            room: "room".into(),
            agent: "parent".into(),
            prompt: "p".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now: 3,
        });
        let mut activity = BTreeMap::from([("parent".to_string(), idle_activity())]);
        annotate_waits(
            &mut activity,
            &[],
            &YieldedSources::of_room(&store, "room", &[]),
            &SourceLabels::from_pairs([("child", "sub-agent builder")]),
        );
        let labels = activity["parent"]
            .liveness
            .waiting_events
            .iter()
            .map(|event| event.label.as_str())
            .collect::<Vec<_>>();
        let kinds = activity["parent"]
            .liveness
            .waiting_events
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>();
        let waiting_on_kind = activity["parent"]
            .liveness
            .waiting_on
            .as_ref()
            .map(|wait| wait.kind);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(labels, vec!["sub-agent builder"]);
        assert_eq!(kinds, vec![AgentWaitKind::SubAgent]);
        assert_eq!(waiting_on_kind, Some(AgentWaitKind::SubAgent));
    }

    #[test]
    fn row_2725_sub_agent_waits_use_sub_agent_kind_while_tasks_keep_task_kinds() {
        let sources = YieldedSources {
            children: vec![ChildAgent {
                parent_id: "orch".into(),
                agent_id: "child-1".into(),
                task_id: Some("child-task-1".into()),
                room_id: "room".into(),
                owner_user_id: "owner".into(),
                label: "sub-agent worker-1".into(),
                since_ms: 1_000,
            }],
            wakes: vec![wake("orch", "t-orch", "timer", "scheduled", 2_000)],
            ..YieldedSources::default()
        };
        let project = |parent: AgentRuntimeActivity| {
            let mut activity = BTreeMap::from([("orch".to_string(), parent)]);
            annotate_waits(&mut activity, &[], &sources, &SourceLabels::default());
            annotate_worker_waits(
                &mut activity,
                &[AwaitedWorker {
                    caller: "orch".into(),
                    worker: "worker-2".into(),
                    name: "worker-2".into(),
                    since_ms: 1_500,
                }],
            );
            activity.remove("orch").unwrap().liveness.waiting_events
        };
        // A running turn lists its awaited worker and timer. Only once the
        // turn ends does the independently running child join that list.
        let working = idle_activity();
        assert_eq!(working.status, AgentRuntimeStatus::Working);
        let events = project(working);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].id, "worker-2");
        assert_eq!(events[0].kind, AgentWaitKind::SubAgent);
        assert_eq!(events[1].kind, AgentWaitKind::Timer);

        let idle = serde_json::from_value(serde_json::json!({
            "status":"idle","prompt_status":"none","busy":false,
            "active_prompt_count":0,"queued_prompt_count":0
        }))
        .unwrap();
        let events = project(idle);
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].kind, AgentWaitKind::SubAgent);
        assert_eq!(events[1].kind, AgentWaitKind::SubAgent);
        assert_eq!(events[2].kind, AgentWaitKind::Timer);
        assert_eq!(
            serde_json::to_value(AgentWaitKind::SubAgent).unwrap(),
            serde_json::json!("sub_agent")
        );
    }

    #[test]
    fn row_2725_archived_and_followed_sub_agents_stay_sub_agent_kind() {
        let mut activity = BTreeMap::from([("orch".to_string(), idle_activity())]);
        let mut task = waiting_task(
            "orch",
            "t-orch",
            &["reg-archived", "reg-own-sub", "reg-other-sub"],
            5_000,
        );
        task.obligations
            .push(crate::durable_state::agent_lifecycle::AgentObligation {
                id: "ob-archived".into(),
                kind: "delegate".into(),
                resource_id: Some("archived-child".into()),
                completion_task_id: Some("archived-child-task".into()),
                status: "open".into(),
                dispatch_state: "accepted".into(),
            });
        let reg_archived = registration("t-orch", "reg-archived", "archived-child", true);
        let mut reg_own_sub = registration("t-orch", "reg-own-sub", "own-sub-agent", true);
        reg_own_sub.peer = true;
        let mut reg_other_sub = registration("t-orch", "reg-other-sub", "other-parents-sub", true);
        reg_other_sub.peer = true;
        let sources = YieldedSources {
            tasks: vec![task],
            registrations: vec![reg_archived, reg_own_sub, reg_other_sub],
            ..YieldedSources::default()
        };
        let labels = SourceLabels::from_pairs_with_parents(
            [
                ("archived-child", "sub-agent gone-worker"),
                ("own-sub-agent", "sub-agent own-helper"),
                ("other-parents-sub", "sub-agent other-helper"),
            ],
            [("own-sub-agent", "orch"), ("other-parents-sub", "agent-b")],
        );
        annotate_waits(&mut activity, &[], &sources, &labels);
        let events = &activity["orch"].liveness.waiting_events;
        assert_eq!(events.len(), 3);
        let kind_of = |id: &str| {
            events
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.kind)
                .expect("event present")
        };
        assert_eq!(
            kind_of("reg-archived"),
            AgentWaitKind::SubAgent,
            "archived delegated child of orch must classify as SubAgent"
        );
        assert_eq!(
            kind_of("reg-own-sub"),
            AgentWaitKind::SubAgent,
            "own descendant sub-agent of orch must classify as SubAgent"
        );
        assert_eq!(
            kind_of("reg-other-sub"),
            AgentWaitKind::Source,
            "peer follow of another agent's sub-agent must stay Source (not in orch's Agents stripe)"
        );
    }

    /// The owner removes one event alone wherever the kernel can end it: a wake of any kind and the
    /// follow of another agent. A sub-agent's end (a source an obligation covers) has no such control.
    #[test]
    fn the_owner_can_remove_a_process_and_a_peer_follow_but_not_a_sub_agents_end() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        let tasks = [waiting_task("a", "t1", &["reg-child", "reg-peer"], 7_000)];
        let mut peer = registration("t1", "reg-peer", "another-agent", true);
        peer.peer = true;
        let registrations = [registration("t1", "reg-child", "child-1", true), peer];
        let wakes = [wake("a", "t1", "process", "running", 9_000)];
        annotate_waits(
            &mut activity,
            &[],
            &YieldedSources {
                tasks: tasks.to_vec(),
                wakes: wakes.to_vec(),
                registrations: registrations.to_vec(),
                children: Vec::new(),
                ..Default::default()
            },
            &SourceLabels::from_pairs([("child-1", "sub-agent sub-agent-1")]),
        );
        let events = &activity["a"].liveness.waiting_events;
        assert_eq!(
            events
                .iter()
                .map(|event| (event.id.as_str(), event.cancel_wake_id.as_deref()))
                .collect::<Vec<_>>(),
            vec![
                ("reg-child", None),
                ("reg-peer", Some("reg-peer")),
                ("wake-9000", Some("wake-9000")),
            ]
        );
    }

    #[test]
    fn row_1256_delegate_sub_agent_wait_exposes_cancel_wake_id() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        let mut task = waiting_task("a", "t1", &["completion-ob-1"], 7_000);
        task.obligations
            .push(crate::durable_state::agent_lifecycle::AgentObligation {
                id: "ob-1".into(),
                kind: "delegate".into(),
                resource_id: Some("sub-reviewer".into()),
                completion_task_id: Some("child-task-1".into()),
                status: "open".into(),
                dispatch_state: "accepted".into(),
            });
        let mut reg = registration("t1", "completion-ob-1", "child-task-1", true);
        reg.obligation_id = Some("ob-1".into());
        annotate_waits(
            &mut activity,
            &[],
            &YieldedSources {
                tasks: vec![task],
                wakes: Vec::new(),
                registrations: vec![reg],
                children: Vec::new(),
                ..Default::default()
            },
            &SourceLabels::from_pairs([("sub-reviewer", "sub-agent reviewer-1")]),
        );
        let events = &activity["a"].liveness.waiting_events;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].label, "sub-agent reviewer-1");
        assert_eq!(
            events[0].cancel_wake_id.as_deref(),
            Some("completion-ob-1"),
            "delegated sub-agent wait must expose cancel_wake_id so owner can stop waiting on it"
        );
    }

    #[test]
    fn row_1256_cancelled_delegate_wait_stays_suppressed_after_parent_settles_while_child_runs() {
        use crate::durable_state::agent_lifecycle::Operation;
        let root =
            std::env::temp_dir().join(format!("chariox-liveness-r1256-{}", uuid::Uuid::new_v4()));
        let store =
            crate::durable_state::DurableKernelStateStore::open(root.join("state.db")).unwrap();
        let apply = |op| store.agent_lifecycle(op).unwrap();
        let base = crate::session::unix_epoch_ms().saturating_sub(10_000);
        let begin = |agent: &str, prompt: &str, now: u64| {
            apply(Operation::Begin {
                owner: "owner".into(),
                room: "room".into(),
                agent: agent.into(),
                prompt: prompt.into(),
                run: Some("run".into()),
                now,
            })
        };
        begin("parent", "p", base + 1);
        apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: "parent".into(),
            prompt: "p".into(),
            run: Some("run".into()),
            id: "ob-1".into(),
            kind: "delegate".into(),
            resource: Some("child".into()),
            now: base + 1,
        });
        apply(Operation::DispatchReceipt {
            id: "ob-1".into(),
            accepted: true,
            resource: Some("child".into()),
        });
        begin("child", "child-task-1", base + 2);
        apply(Operation::BindDelegate {
            parent_task: "p".into(),
            child_task: "child-task-1".into(),
        });
        apply(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: vec!["completion-ob-1".into()],
            cursor: 0,
            deadline: Some(base + 60_000),
            reason: "child result".into(),
            now: base + 2,
        });
        apply(Operation::Settle {
            room: "room".into(),
            agent: "parent".into(),
            prompt: "p".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now: base + 3,
        });
        // Owner stops waiting on the sub-agent without stopping the child.
        apply(Operation::EndOwnerFollow {
            registration: "completion-ob-1".into(),
            room: "room".into(),
            owner: "owner".into(),
        });
        // Parent handles the source_lost inbox event and finishes its wake turn while child-task-1 keeps running.
        for ev in store.agent_inbox("room", "parent", 0).unwrap() {
            apply(Operation::Ack {
                room: "room".into(),
                agent: "parent".into(),
                sequence: ev.sequence,
                handled: true,
                now: base + 4,
                reader: None,
            });
        }
        begin("parent", "p-wake", base + 4);
        apply(Operation::Settle {
            room: "room".into(),
            agent: "parent".into(),
            prompt: "p-wake".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now: base + 5,
        });
        let mut child_agent = crate::agent::AgentInstance::new(
            "child",
            "child-ref",
            "room",
            Some("reviewer-1".into()),
            "codex",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        );
        child_agent.set_owner_user_id("owner");
        child_agent.set_parent_agent(Some(crate::agent::AgentRef::local("parent")));
        let sources = YieldedSources::of_room(&store, "room", &[child_agent.clone()]);
        assert!(
            sources.tasks.is_empty(),
            "parent task settled and left agent_waiting_tasks"
        );
        assert_eq!(sources.children.len(), 1, "child-task-1 is still running");
        let mut activity = BTreeMap::from([("parent".to_string(), idle_activity())]);
        activity.get_mut("parent").unwrap().status = AgentRuntimeStatus::Idle;
        annotate_waits(
            &mut activity,
            &[],
            &sources,
            &SourceLabels::from_pairs([("child", "sub-agent reviewer-1")]),
        );
        assert!(
            activity["parent"].liveness.waiting_events.is_empty(),
            "cancelled delegate wait must stay suppressed after parent settles: {:?}",
            activity["parent"].liveness.waiting_events
        );
        // A later NEW task on the same child is NOT suppressed by the earlier cancelled delegation.
        apply(Operation::Settle {
            room: "room".into(),
            agent: "child".into(),
            prompt: "child-task-1".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now: base + 6,
        });
        begin("child", "child-task-2", base + 60_000);
        let sources_next = YieldedSources::of_room(&store, "room", &[child_agent]);
        let mut activity_next = BTreeMap::from([("parent".to_string(), idle_activity())]);
        activity_next.get_mut("parent").unwrap().status = AgentRuntimeStatus::Idle;
        annotate_waits(
            &mut activity_next,
            &[],
            &sources_next,
            &SourceLabels::from_pairs([("child", "sub-agent reviewer-1")]),
        );
        assert_eq!(
            activity_next["parent"].liveness.waiting_events.len(),
            1,
            "a newer task on the child must still appear as a wait"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Miguel 11-16: a waiting agent says what would wake it: every armed wake and every source it is registered for.
    #[test]
    fn a_waiting_agent_lists_every_event_it_waits_on_oldest_first() {
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        let tasks = [waiting_task(
            "a",
            "t1",
            &["reg-child", "reg-run", "reg-done", "r"],
            7_000,
        )];
        let registrations = [
            registration("t1", "reg-child", "child-1", true),
            registration("t1", "reg-run", "run-9", true),
            registration("t1", "reg-done", "gone", false),
            registration("t1", "r", "wake-9000", true),
        ];
        let wakes = [
            wake("a", "t1", "timer", "scheduled", 9_000),
            wake("a", "t1", "process", "exited", 8_000),
        ];
        let labels = SourceLabels::from_pairs([
            ("child-1", "sub-agent sub-agent-1"),
            ("run-9", "workflow Review"),
        ]);
        annotate_waits(
            &mut activity,
            &[],
            &YieldedSources {
                tasks: tasks.to_vec(),
                wakes: wakes.to_vec(),
                registrations: registrations.to_vec(),
                children: Vec::new(),
                ..Default::default()
            },
            &labels,
        );
        let events = &activity["a"].liveness.waiting_events;
        assert_eq!(
            events
                .iter()
                .map(|event| (
                    event.label.as_str(),
                    event.since_ms,
                    event.cancel_wake_id.as_deref()
                ))
                .collect::<Vec<_>>(),
            vec![
                ("sub-agent sub-agent-1", 7_000, None),
                ("workflow Review", 7_000, None),
                ("timer build", 9_000, Some("wake-9000")),
            ],
            "the live registrations and the live timer; an ended source or wake is not waited on"
        );
        assert!(events
            .iter()
            .all(|event| event.task_id == "t1" && event.wait_started_at_ms == 7_000));
    }

    #[test]
    fn agent_state_label_and_agent_projection_follow_runtime_activity() {
        use crate::agent::{AgentInstance, AgentState, GridPosition};

        let make_agent = |id: &str, agent_ref: &str| {
            AgentInstance::new(
                id,
                agent_ref,
                "s1",
                None,
                "opencode",
                None,
                None,
                None,
                GridPosition::new(0, 0, 1, 1),
            )
        };

        let mut idle = idle_activity();
        idle.status = AgentRuntimeStatus::Idle;
        idle.busy = false;
        idle.active_prompt_count = 0;

        let mut working = idle.clone();
        working.status = AgentRuntimeStatus::Working;
        working.busy = true;
        working.active_prompt_count = 1;

        let mut waiting = idle.clone();
        waiting.liveness.waiting_on = Some(AgentWaitingOn {
            kind: AgentWaitKind::Timer,
            detail: "check".to_string(),
            resource: None,
            since_ms: 1_000,
            due_at_ms: None,
        });

        let mut errored = idle.clone();
        errored.status = AgentRuntimeStatus::Error;

        let mut ended_deadline = idle.clone();
        ended_deadline.status = AgentRuntimeStatus::EndedDeadline;

        for stored in [AgentState::Idle, AgentState::Focused] {
            let mut agent = make_agent("a1", "r1");
            agent.set_state(stored);
            assert_eq!(agent_state_label(&agent, Some(&working)), "working");
            assert_eq!(agent_state_label(&agent, Some(&waiting)), "waiting");
            assert_eq!(agent_state_label(&agent, Some(&errored)), "error");
            assert_eq!(
                agent_state_label(&agent, Some(&ended_deadline)),
                "ended (deadline)"
            );
            assert_eq!(
                agent_state_label(&agent, Some(&idle)),
                if stored == AgentState::Focused {
                    "focused"
                } else {
                    "idle"
                }
            );

            let mut projected = agent.clone();
            apply_runtime_activity_to_agent(&mut projected, Some(&working));
            assert_eq!(projected.state(), AgentState::Working);
            assert!(projected.is_processing());

            apply_runtime_activity_to_agent(&mut projected, Some(&idle));
            assert_eq!(projected.state(), AgentState::Idle);
            assert!(!projected.is_processing());
        }

        let mut focused_idle = make_agent("a2", "r2");
        focused_idle.set_state(AgentState::Focused);
        apply_runtime_activity_to_agent(&mut focused_idle, Some(&idle));
        assert_eq!(focused_idle.state(), AgentState::Focused);
        assert!(!focused_idle.is_processing());

        let mut stale = make_agent("a3", "r3");
        stale.set_state(AgentState::Working);
        stale.set_processing(true);
        assert_eq!(agent_state_label(&stale, Some(&idle)), "idle");
        apply_runtime_activity_to_agent(&mut stale, Some(&idle));
        assert_eq!(stale.state(), AgentState::Idle);
        assert!(!stale.is_processing());
    }

    #[test]
    fn apply_runtime_activity_preserves_last_activity_at_ms_and_clears_stale_error() {
        use crate::agent::{AgentInstance, AgentState, GridPosition};

        const FIXED_TS: u64 = 1_700_000_000_000;
        let base = AgentInstance::new(
            "a-ts",
            "r-ts",
            "s1",
            None,
            "opencode",
            None,
            None,
            None,
            GridPosition::new(0, 0, 1, 1),
        );
        let mut wire = serde_json::to_value(&base).expect("agent should serialize");
        wire["last_activity_at_ms"] = serde_json::json!(FIXED_TS);
        let base: AgentInstance = serde_json::from_value(wire).expect("agent should deserialize");
        assert_eq!(base.last_activity_at_ms(), FIXED_TS);

        let mut idle = idle_activity();
        idle.status = AgentRuntimeStatus::Idle;
        idle.busy = false;

        let mut working = idle.clone();
        working.status = AgentRuntimeStatus::Working;
        working.busy = true;
        working.active_prompt_count = 1;

        let mut errored = idle.clone();
        errored.status = AgentRuntimeStatus::Error;

        let mut ended_deadline = idle.clone();
        ended_deadline.status = AgentRuntimeStatus::EndedDeadline;

        let mut agent = base.clone();
        apply_runtime_activity_to_agent(&mut agent, Some(&working));
        assert_eq!(agent.state(), AgentState::Working);
        assert!(agent.is_processing());
        assert_eq!(
            agent.last_activity_at_ms(),
            FIXED_TS,
            "projection must not clobber last_activity_at_ms on Working"
        );

        apply_runtime_activity_to_agent(&mut agent, Some(&errored));
        assert_eq!(agent.state(), AgentState::Error);
        assert!(!agent.is_processing());
        assert_eq!(
            agent.last_activity_at_ms(),
            FIXED_TS,
            "projection must not clobber last_activity_at_ms on Error"
        );

        apply_runtime_activity_to_agent(&mut agent, Some(&idle));
        assert_eq!(
            agent.state(),
            AgentState::Idle,
            "Idle runtime activity must clear stale AgentState::Error"
        );
        assert!(!agent.is_processing());
        assert_eq!(
            agent.last_activity_at_ms(),
            FIXED_TS,
            "projection must not clobber last_activity_at_ms on Idle"
        );

        apply_runtime_activity_to_agent(&mut agent, Some(&errored));
        assert_eq!(agent.state(), AgentState::Error);
        apply_runtime_activity_to_agent(&mut agent, Some(&ended_deadline));
        assert_eq!(
            agent.state(),
            AgentState::Idle,
            "EndedDeadline runtime activity must clear stale AgentState::Error"
        );
        assert!(!agent.is_processing());
        assert_eq!(
            agent.last_activity_at_ms(),
            FIXED_TS,
            "projection must not clobber last_activity_at_ms on EndedDeadline"
        );
    }

    #[test]
    fn row818_non_provider_waits_and_running_children_clear_stalled() {
        let now = 100 * MINUTE;
        let stalled_activity = || {
            let mut activity = idle_activity();
            activity.liveness = AgentLiveness::of_provider(
                &AgentRuntimeStatus::Working,
                Some(now - 20 * MINUTE),
                None,
                None,
                now,
            );
            assert!(activity.liveness.stalled);
            activity
        };

        // Held/paused command clears stalled.
        let mut held = BTreeMap::from([("a".to_string(), stalled_activity())]);
        annotate_waits(
            &mut held,
            &[row("a", paused_since(now - 15 * MINUTE))],
            &YieldedSources::default(),
            &SourceLabels::default(),
        );
        assert!(
            !held["a"].liveness.stalled,
            "a paused command must clear liveness.stalled"
        );

        // Awaited worker (chariox.agents.run) clears stalled.
        let mut worker = BTreeMap::from([("a".to_string(), stalled_activity())]);
        annotate_worker_waits(
            &mut worker,
            &[AwaitedWorker {
                caller: "a".into(),
                worker: "w1".into(),
                name: "w1".into(),
                since_ms: now - 15 * MINUTE,
            }],
        );
        assert!(
            !worker["a"].liveness.stalled,
            "an awaited worker must clear liveness.stalled"
        );

        // Running sub-agent child clears stalled on its working parent without marking it waiting.
        let mut parent = BTreeMap::from([("a".to_string(), stalled_activity())]);
        let sources = YieldedSources {
            tasks: Vec::new(),
            wakes: Vec::new(),
            registrations: Vec::new(),
            children: vec![ChildAgent {
                parent_id: "a".into(),
                agent_id: "w1".into(),
                task_id: Some("task-w1".into()),
                room_id: "room".into(),
                owner_user_id: "owner".into(),
                label: "sub-agent w1".into(),
                since_ms: now - 15 * MINUTE,
            }],
            ..Default::default()
        };
        annotate_waits(&mut parent, &[], &sources, &SourceLabels::default());
        assert!(
            !parent["a"].liveness.stalled,
            "a working parent with an active running sub-agent must not be stalled"
        );
        assert!(!parent["a"].waiting);
    }

    #[test]
    fn annotate_cards_replaces_in_flight_tool_wait_with_card_wait() {
        use crate::session::{
            ProjectId, RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
            RuntimeInteractionLevel, RuntimeSession,
        };

        let mut session = RuntimeSession::new(
            "s-card-wait",
            ProjectId::test(),
            None,
            "ws",
            "wt",
            "machine",
            "daemon",
        );
        let card = RuntimeInteraction::new(
            "app-confirm-mail-1",
            "a",
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Warning,
            Some("Send email to alice@example.com?".into()),
            "To: alice@example.com",
            vec![RuntimeInteractionChoice::new(
                "confirm", "Send", "confirm", None,
            )],
            None,
            Some(300),
            Some("cancel".into()),
        );
        // Card was raised AFTER the in-flight tool started (e.g. tool started at t=1_000).
        let tool_started_ms = card.requested_at_ms().saturating_sub(500);
        session.add_interaction_fixture(card);

        let mut working = idle_activity();
        working.status = AgentRuntimeStatus::Working;
        working.liveness = AgentLiveness::of_provider(
            &AgentRuntimeStatus::Working,
            Some(tool_started_ms),
            Some(tool_started_ms),
            Some(("chariox.app_view_invoke".to_owned(), tool_started_ms)),
            tool_started_ms + 600,
        );
        assert_eq!(
            working.liveness.waiting_on.as_ref().map(|on| on.kind),
            Some(AgentWaitKind::Tool)
        );

        let mut activity = BTreeMap::from([("a".to_string(), working)]);
        annotate_cards(&mut activity, &session, &std::collections::HashSet::new());

        let liveness = &activity["a"].liveness;
        assert_eq!(liveness.waiting_events.len(), 1);
        assert_eq!(liveness.waiting_events[0].kind, AgentWaitKind::Card);
        let on = liveness.waiting_on.as_ref().expect("waiting_on present");
        assert_eq!(
            on.kind,
            AgentWaitKind::Card,
            "annotate_cards must supersede an in-flight Tool wait with the blocking Card"
        );
        assert_eq!(on.detail, "'Send email to alice@example.com?'");
        assert!(
            !liveness
                .wait_line()
                .unwrap_or_default()
                .starts_with("running "),
            "wait_line must not combine Tool prefix with Card label: {:?}",
            liveness.wait_line()
        );
    }

    /// Row 1382 (live phone bug 2): an `owner_wait` wake backing an active confirmation card must
    /// project as `AgentWaitKind::Card` keyed by the card id, deduplicate with `annotate_cards`
    /// into a single card wait without any `"event ..."` prefix or `stop_ends` entry, and preserve
    /// unrelated wakes (such as a timer) alongside it.
    #[test]
    fn owner_wait_wake_for_active_card_deduplicates_into_single_card_wait() {
        use crate::session::{
            ProjectId, RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
            RuntimeInteractionLevel, RuntimeSession,
        };

        let mut session = RuntimeSession::new(
            "s-owner-wait",
            ProjectId::test(),
            None,
            "ws",
            "wt",
            "machine",
            "daemon",
        );
        let card = RuntimeInteraction::new(
            "app-confirm-mail-1",
            "a",
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Warning,
            Some("Send email to alice@example.com?".into()),
            "To: alice@example.com",
            vec![RuntimeInteractionChoice::new(
                "confirm", "Send", "confirm", None,
            )],
            None,
            Some(300),
            Some("cancel".into()),
        );
        let card_ms = card.requested_at_ms();
        session.add_interaction_fixture(card);

        let mut owner_wake = wake(
            "a",
            "t1",
            "owner_wait",
            "starting",
            card_ms.saturating_sub(2),
        );
        owner_wake.id = "wake-card-1".into();
        owner_wake.label = "Send email to alice@example.com?: waiting for the person".into();
        owner_wake.detail = serde_json::json!({ "interaction_id": "app-confirm-mail-1" });

        // Detached case (turn still running or finished, task not yielded).
        let sources = YieldedSources {
            tasks: Vec::new(),
            wakes: vec![owner_wake.clone()],
            registrations: Vec::new(),
            children: Vec::new(),
            cancelled_delegate_waits: Vec::new(),
            ..Default::default()
        };
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        annotate_waits(&mut activity, &[], &sources, &SourceLabels::default());
        annotate_cards(&mut activity, &session, &std::collections::HashSet::new());

        let liveness = &activity["a"].liveness;
        assert_eq!(
            liveness.waiting_events.len(),
            1,
            "{:?}",
            liveness.waiting_events
        );
        assert_eq!(liveness.waiting_events[0].id, "app-confirm-mail-1");
        assert_eq!(liveness.waiting_events[0].kind, AgentWaitKind::Card);
        assert_eq!(
            liveness.waiting_events[0].label,
            "your answer on 'Send email to alice@example.com?'"
        );
        assert_eq!(liveness.waiting_events[0].cancel_wake_id, None);
        assert!(
            !liveness.waiting_events[0].label.starts_with("event "),
            "must never leak 'event ...' prefix: {}",
            liveness.waiting_events[0].label
        );
        let on = liveness.waiting_on.as_ref().expect("waiting_on present");
        assert_eq!(on.kind, AgentWaitKind::Card);
        assert_eq!(on.detail, "'Send email to alice@example.com?'");
        assert!(
            liveness.stop_ends.is_empty(),
            "person-card owner_wait outlives Stop and must not appear in stop_ends: {:?}",
            liveness.stop_ends
        );

        // Unrelated timer wake alongside the open card is still preserved in both waiting_events and stop_ends.
        let mut timer_wake = wake("a", "t2", "timer", "scheduled", card_ms + 50);
        timer_wake.id = "wake-timer-1".into();
        timer_wake.label = "check review".into();
        timer_wake.next_due_ms = Some(card_ms + 60_000);
        let mixed = YieldedSources {
            tasks: Vec::new(),
            wakes: vec![owner_wake, timer_wake],
            registrations: Vec::new(),
            children: Vec::new(),
            cancelled_delegate_waits: Vec::new(),
            ..Default::default()
        };
        let mut with_timer = BTreeMap::from([("a".to_string(), idle_activity())]);
        annotate_waits(&mut with_timer, &[], &mixed, &SourceLabels::default());
        annotate_cards(&mut with_timer, &session, &std::collections::HashSet::new());
        let events = &with_timer["a"].liveness.waiting_events;
        assert_eq!(events.len(), 2, "{events:?}");
        assert!(events
            .iter()
            .any(|e| e.kind == AgentWaitKind::Card && e.id == "app-confirm-mail-1"));
        assert!(events
            .iter()
            .any(|e| e.kind == AgentWaitKind::Timer && e.label == "timer check review"));
        assert_eq!(with_timer["a"].liveness.stop_ends.len(), 1);
        assert_eq!(with_timer["a"].liveness.stop_ends[0].label, "check review");
    }

    /// Row 1382 review P2: when two active cards coexist (an older card without a wake and a
    /// newer card that replaces its own `owner_wait` wake), `waiting_on` must preserve the older
    /// card and stay consistent with `waiting_events[0]`.
    #[test]
    fn annotate_cards_keeps_older_card_in_waiting_on_when_newer_card_replaces_wake() {
        use crate::session::{
            ProjectId, RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
            RuntimeInteractionLevel, RuntimeSession,
        };

        let mut session = RuntimeSession::new(
            "s-two-cards",
            ProjectId::test(),
            None,
            "ws",
            "wt",
            "machine",
            "daemon",
        );
        let older = RuntimeInteraction::new(
            "app-confirm-1-older",
            "a",
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Warning,
            Some("Older decision".into()),
            "First",
            vec![RuntimeInteractionChoice::new("ok", "OK", "ok", None)],
            None,
            Some(300),
            Some("cancel".into()),
        )
        .with_asking_task_id("t1".to_owned());
        let older_ms = older.requested_at_ms();
        let mut newer = RuntimeInteraction::new(
            "app-confirm-2-newer",
            "a",
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Warning,
            Some("Send email to bob@example.com?".into()),
            "Second",
            vec![RuntimeInteractionChoice::new(
                "confirm", "Send", "confirm", None,
            )],
            None,
            Some(300),
            Some("cancel".into()),
        )
        .with_asking_task_id("t2".to_owned());
        // Ensure `newer` is strictly newer than `older`.
        let mut newer_json = serde_json::to_value(&newer).unwrap();
        newer_json["requested_at_ms"] = serde_json::json!(older_ms + 500);
        newer = serde_json::from_value(newer_json).unwrap();
        assert_eq!(newer.requested_at_ms(), older_ms + 500);

        session.add_interaction_fixture(older);
        session.add_interaction_fixture(newer);

        let mut newer_wake = wake("a", "t2", "owner_wait", "starting", older_ms + 498);
        newer_wake.id = "wake-card-2".into();
        newer_wake.label = "Send email to bob@example.com?: waiting for the person".into();
        newer_wake.detail = serde_json::json!({ "interaction_id": "app-confirm-2-newer" });

        let sources = YieldedSources {
            tasks: Vec::new(),
            wakes: vec![newer_wake],
            registrations: Vec::new(),
            children: Vec::new(),
            cancelled_delegate_waits: Vec::new(),
            ..Default::default()
        };
        let mut activity = BTreeMap::from([("a".to_string(), idle_activity())]);
        annotate_waits(&mut activity, &[], &sources, &SourceLabels::default());
        annotate_cards(&mut activity, &session, &std::collections::HashSet::new());

        let liveness = &activity["a"].liveness;
        assert_eq!(
            liveness.waiting_events.len(),
            2,
            "{:?}",
            liveness.waiting_events
        );
        assert_eq!(liveness.waiting_events[0].id, "app-confirm-1-older");
        assert_eq!(liveness.waiting_events[1].id, "app-confirm-2-newer");
        let on = liveness.waiting_on.as_ref().expect("waiting_on present");
        assert_eq!(on.kind, AgentWaitKind::Card);
        assert_eq!(
            on.detail, "'Older decision'",
            "newer card replacing its wake must not overwrite the older active card in waiting_on"
        );
        assert_eq!(on.since_ms, older_ms);
    }

    /// Row 2820: a detached timer or watched process from an earlier settled turn stays listed in
    /// `waiting_events`, but must not overwrite a live `Working` turn's `Tool` or `Provider` wait
    /// (which would suppress stall / still-command notices). Once the agent is idle and waiting on
    /// purpose, `waiting_on` names that timer and raises no stall.
    #[test]
    fn row2820_detached_timer_from_earlier_turn_does_not_mask_working_tool_or_provider_wait() {
        let mut working = idle_activity();
        working.liveness = AgentLiveness::of_provider(
            &AgentRuntimeStatus::Working,
            Some(1_000),
            Some(1_000),
            Some(("Bash".into(), 1_000)),
            20 * MINUTE,
        );
        let sources = YieldedSources {
            tasks: vec![task("a", "t-earlier", "done")],
            wakes: vec![wake("a", "t-earlier", "timer", "scheduled", 500)],
            registrations: Vec::new(),
            children: Vec::new(),
            ..Default::default()
        };
        let mut map = BTreeMap::from([("a".to_string(), working)]);
        annotate_waits(&mut map, &[], &sources, &SourceLabels::default());
        let on = map["a"].liveness.waiting_on.as_ref().unwrap();
        assert_eq!(on.kind, AgentWaitKind::Tool);
        assert_eq!(on.detail, "Bash");
        assert_eq!(map["a"].liveness.waiting_events.len(), 1);
        assert_eq!(
            map["a"].liveness.waiting_events[0].kind,
            AgentWaitKind::Timer
        );

        // Once the turn settles (Idle), the intentional timer wait becomes `waiting_on` cleanly.
        let mut waiting_on_purpose = idle_activity();
        waiting_on_purpose.status = AgentRuntimeStatus::Idle;
        let mut idle_map = BTreeMap::from([("a".to_string(), waiting_on_purpose)]);
        annotate_waits(&mut idle_map, &[], &sources, &SourceLabels::default());
        let idle_on = idle_map["a"].liveness.waiting_on.as_ref().unwrap();
        assert_eq!(idle_on.kind, AgentWaitKind::Timer);
        assert!(!idle_map["a"].liveness.stalled);
    }

    #[test]
    fn row_3025_remote_peer_follow_never_leaks_raw_kernel_room_agent_ids() {
        let mut waiting = task("follower", "t1", "waiting");
        waiting.wait = Some(crate::durable_state::agent_lifecycle::AgentWait {
            registration_ids: vec!["sub-peer-1".into()],
            inbox_cursor: 0,
            deadline_ms: Some(90_000),
            started_at_ms: 5_000,
            last_checked_at_ms: 5_000,
        });
        let sources = YieldedSources {
            tasks: vec![waiting],
            wakes: Vec::new(),
            registrations: vec![Registration {
                id: "sub-peer-1".into(),
                task_id: "t1".into(),
                source_id:
                    "demo-worker-0123456/00112233aabbccdd/agent-0123456789abcdef0123456789abcdef"
                        .into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: true,
            }],
            children: Vec::new(),
            ..Default::default()
        };
        let mut activity = BTreeMap::from([("follower".to_string(), idle_activity())]);
        annotate_waits(&mut activity, &[], &sources, &SourceLabels::default());
        let liveness = &activity["follower"].liveness;
        assert_eq!(liveness.waiting_events.len(), 1);
        assert_eq!(liveness.waiting_events[0].label, "another agent");
        assert_eq!(
            liveness.waiting_on.as_ref().unwrap().detail,
            "another agent"
        );

        // Missing alias with known machine name falls back to "an agent on <machine name>".
        let mut with_machine = BTreeMap::from([("follower".to_string(), idle_activity())]);
        let machine_labels = SourceLabels::default().with_kernel_names(BTreeMap::from([(
            "demo-worker-0123456".into(),
            "worker-box".into(),
        )]));
        annotate_waits(&mut with_machine, &[], &sources, &machine_labels);
        assert_eq!(
            with_machine["follower"].liveness.waiting_events[0].label,
            "an agent on worker-box"
        );
        assert_eq!(
            with_machine["follower"]
                .liveness
                .waiting_on
                .as_ref()
                .unwrap()
                .detail,
            "an agent on worker-box"
        );

        // Stored alias from PeerAgentSubscribed names the agent directly.
        let mut sources_with_alias = sources;
        sources_with_alias
            .registration_labels
            .insert("sub-peer-1".into(), "agent helper-b".into());
        let mut with_alias = BTreeMap::from([("follower".to_string(), idle_activity())]);
        annotate_waits(&mut with_alias, &[], &sources_with_alias, &machine_labels);
        assert_eq!(
            with_alias["follower"].liveness.waiting_events[0].label,
            "agent helper-b"
        );
        assert_eq!(
            with_alias["follower"]
                .liveness
                .waiting_on
                .as_ref()
                .unwrap()
                .detail,
            "agent helper-b"
        );
    }

    #[test]
    fn row2448_second_look_errored_parent_with_running_child_does_not_set_pane_waiting() {
        let sources = YieldedSources {
            children: vec![ChildAgent {
                parent_id: "parent-a".into(),
                agent_id: "child-w1".into(),
                task_id: Some("task-w1".into()),
                room_id: "room".into(),
                owner_user_id: "owner".into(),
                label: "sub-agent w1".into(),
                since_ms: 1_000,
            }],
            ..Default::default()
        };
        let mut errored = idle_activity();
        errored.status = AgentRuntimeStatus::Error;
        let mut errored_map = BTreeMap::from([("parent-a".to_string(), errored)]);
        annotate_waits(&mut errored_map, &[], &sources, &SourceLabels::default());
        assert!(
            !errored_map["parent-a"].waiting,
            "errored parent with running child must not set pane waiting=true"
        );

        let mut idle = idle_activity();
        idle.status = AgentRuntimeStatus::Idle;
        idle.busy = false;
        let mut idle_map = BTreeMap::from([("parent-a".to_string(), idle)]);
        annotate_waits(&mut idle_map, &[], &sources, &SourceLabels::default());
        assert!(
            idle_map["parent-a"].waiting,
            "idle parent with running child must set pane waiting=true"
        );
    }
}
