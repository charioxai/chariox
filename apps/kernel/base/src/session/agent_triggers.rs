// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Agent triggers fire prompts into an agent's own conversation.
//! `/wait-in` and `/wait-every` are schedule triggers.
use serde::{Deserialize, Serialize};

use super::{WorkflowScheduleOverlapPolicy, WorkflowScheduleTrigger};

/// What a firing does while its agent is running a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTriggerBusyPolicy {
    /// Wait in the agent's prompt queue.
    Queue,
    /// Join the running turn.
    Steer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTriggerRepeat {
    /// `/wait-in`: one firing, then the trigger is removed.
    Once,
    Every,
}

/// When a schedule trigger fires: the Workflows panel's schedule options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSchedule {
    pub trigger: WorkflowScheduleTrigger,
    pub repeat: AgentTriggerRepeat,
    pub overlap_policy: WorkflowScheduleOverlapPolicy,
    /// Firings after which a repeating trigger is done; `None` never stops.
    pub max_runs: Option<u64>,
}

impl AgentSchedule {
    /// A `/wait-in` or `/wait-every` schedule.
    pub fn interval(every_seconds: u64, repeat: AgentTriggerRepeat) -> Self {
        Self {
            trigger: WorkflowScheduleTrigger::interval(every_seconds),
            repeat,
            overlap_policy: WorkflowScheduleOverlapPolicy::Skip,
            max_runs: None,
        }
    }
}

/// What a notification trigger listens to: one exit of a workflow, or one
/// outgoing event of an installed App.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentTriggerNotificationSource {
    Workflow {
        source_id: String,
    },
    App {
        installation_id: String,
        event_name: String,
    },
}

/// What the owner lets the agents of an HTTP trigger's visitors do beyond reading the shared
/// folder. Everything is off until the owner turns it on, and only what this kernel keeps to is
/// named here: the page offers exactly these.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisitorAccess {
    /// Change the files of the shared folder.
    #[serde(default)]
    pub change_files: bool,
}

impl VisitorAccess {
    /// Changes what `changes` names; with an unknown name nothing changes.
    pub fn with(
        mut self,
        changes: &std::collections::BTreeMap<String, bool>,
    ) -> Result<Self, String> {
        for (name, allowed) in changes {
            match name.as_str() {
                "change_files" => self.change_files = *allowed,
                _ => return Err(format!("this machine cannot let visitors use `{name}`")),
            }
        }
        Ok(self)
    }

    /// Whether something `other` allows is not allowed here.
    pub fn allows_less_than(self, other: Self) -> bool {
        other.change_files && !self.change_files
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentTriggerSource {
    Http {
        ingress_id: String,
        port: std::num::NonZeroU16,
        /// Protocol 1091; a trigger stored before it allows nothing.
        #[serde(default)]
        visitor_access: VisitorAccess,
        #[serde(flatten)]
        options: super::AgentHttpOptions,
    },
    Schedule {
        trigger: WorkflowScheduleTrigger,
        repeat: AgentTriggerRepeat,
        overlap_policy: WorkflowScheduleOverlapPolicy,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_runs: Option<u64>,
        next_run_at_ms: u64,
    },
    /// Every occurrence of the source is queued as a prompt of the agent.
    Notification {
        source: AgentTriggerNotificationSource,
        /// The subscription that carries the occurrences to this trigger.
        subscription_id: String,
        /// The source as the picker named it when the trigger was created.
        display_name: String,
        /// False while the source's kernel is not reachable or the source is gone: the
        /// trigger stays, but nothing can fire it. The kernel recomputes it from its
        /// notification inventory; it is not a setting.
        source_available: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTriggerOutcome {
    Started,
    Queued,
    Steered,
    Coalesced,
}

/// What the pane shows next to a trigger firing it could not confirm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerDeliveryState {
    /// The provider may or may not hold the message; it is never sent again by itself.
    NotConfirmed,
    /// A person sent the firing once more.
    Resent,
}

/// A firing whose delivery could not be confirmed, kept so the person can
/// resend it. Every firing is already in the transcript as a labelled prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerDelivery {
    prompt_id: String,
    trigger_id: String,
    agent_id: String,
    origin: super::PromptOrigin,
    prompt: String,
    busy_policy: AgentTriggerBusyPolicy,
    state: TriggerDeliveryState,
    recorded_at_ms: u64,
}

impl TriggerDelivery {
    pub fn not_confirmed(
        prompt_id: &str,
        trigger_id: &str,
        agent_id: &str,
        origin: super::PromptOrigin,
        prompt: &str,
        busy_policy: AgentTriggerBusyPolicy,
        recorded_at_ms: u64,
    ) -> Self {
        Self {
            prompt_id: prompt_id.to_string(),
            trigger_id: trigger_id.to_string(),
            agent_id: agent_id.to_string(),
            origin,
            prompt: prompt.to_string(),
            busy_policy,
            state: TriggerDeliveryState::NotConfirmed,
            recorded_at_ms,
        }
    }

    pub fn prompt_id(&self) -> &str {
        &self.prompt_id
    }

    pub fn trigger_id(&self) -> &str {
        &self.trigger_id
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub fn origin(&self) -> super::PromptOrigin {
        self.origin
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    pub fn busy_policy(&self) -> AgentTriggerBusyPolicy {
        self.busy_policy
    }

    pub fn state(&self) -> TriggerDeliveryState {
        self.state
    }

    pub fn set_state(&mut self, state: TriggerDeliveryState) {
        self.state = state;
    }
}

/// How an agent's own notification listener was set: what a responsible trigger replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplacedListener {
    prompt: String,
    enabled: bool,
    busy_policy: AgentTriggerBusyPolicy,
}

impl ReplacedListener {
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn busy_policy(&self) -> AgentTriggerBusyPolicy {
        self.busy_policy
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTrigger {
    id: String,
    agent_id: String,
    /// Absent for `/wait` schedules created before agent triggers existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_by_user_id: Option<String>,
    source: AgentTriggerSource,
    busy_policy: AgentTriggerBusyPolicy,
    prompt: String,
    enabled: bool,
    created_at_ms: u64,
    #[serde(default)]
    fired: u64,
    #[serde(default)]
    coalesced: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_fired_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_outcome: Option<AgentTriggerOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
    /// Set on the trigger the kernel keeps for a workflow's responsible agent. A person never
    /// creates, lists or edits it; setting the responsible does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    responsible_for: Option<super::workflow_responsible::ResponsibleForWorkflow>,
    /// The agent's own listener on the same source, which this responsible trigger replaced: the
    /// agent hears each run once, and the listener comes back when the responsible changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced_listener: Option<ReplacedListener>,
    #[serde(skip)]
    dispatch_in_flight: bool,
    #[serde(skip)]
    dispatch_generation: u64,
}

impl AgentTrigger {
    pub fn schedule(
        id: impl Into<String>,
        agent_id: impl Into<String>,
        created_by_user_id: impl Into<String>,
        schedule: AgentSchedule,
        busy_policy: AgentTriggerBusyPolicy,
        prompt: impl Into<String>,
        created_at_ms: u64,
    ) -> Result<Self, String> {
        let next_run_at_ms = schedule.trigger.next_run_after_ms(created_at_ms)?;
        Ok(Self {
            id: id.into(),
            agent_id: agent_id.into(),
            created_by_user_id: Some(created_by_user_id.into()),
            source: AgentTriggerSource::Schedule {
                trigger: schedule.trigger,
                repeat: schedule.repeat,
                overlap_policy: schedule.overlap_policy,
                max_runs: schedule.max_runs,
                next_run_at_ms,
            },
            busy_policy,
            prompt: prompt.into(),
            enabled: true,
            created_at_ms,
            fired: 0,
            coalesced: 0,
            last_fired_at_ms: None,
            last_outcome: None,
            last_error: None,
            dispatch_in_flight: false,
            dispatch_generation: 0,
            responsible_for: None,
            replaced_listener: None,
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Every field of a new HTTP trigger is required and distinct."
    )]
    pub fn http(
        id: String,
        agent_id: &str,
        owner: &str,
        port: std::num::NonZeroU16,
        options: super::AgentHttpOptions,
        policy: AgentTriggerBusyPolicy,
        prompt: String,
        now_ms: u64,
    ) -> Self {
        Self {
            id,
            agent_id: agent_id.into(),
            created_by_user_id: Some(owner.into()),
            source: AgentTriggerSource::Http {
                ingress_id: new_address_key(),
                port,
                visitor_access: VisitorAccess::default(),
                options,
            },
            busy_policy: policy,
            prompt,
            enabled: true,
            created_at_ms: now_ms,
            fired: 0,
            coalesced: 0,
            last_fired_at_ms: None,
            last_outcome: None,
            last_error: None,
            dispatch_in_flight: false,
            dispatch_generation: 0,
            responsible_for: None,
            replaced_listener: None,
        }
    }

    /// A notification trigger always queues: its busy policy is fixed.
    #[expect(
        clippy::too_many_arguments,
        reason = "Every field of a new notification trigger is required and distinct."
    )]
    pub fn notification(
        id: String,
        agent_id: &str,
        owner: &str,
        source: AgentTriggerNotificationSource,
        subscription_id: String,
        display_name: String,
        prompt: String,
        busy_policy: AgentTriggerBusyPolicy,
        now_ms: u64,
    ) -> Self {
        Self {
            id,
            agent_id: agent_id.into(),
            created_by_user_id: Some(owner.into()),
            source: AgentTriggerSource::Notification {
                source,
                subscription_id,
                display_name,
                source_available: true,
            },
            busy_policy,
            prompt,
            enabled: true,
            created_at_ms: now_ms,
            fired: 0,
            coalesced: 0,
            last_fired_at_ms: None,
            last_outcome: None,
            last_error: None,
            dispatch_in_flight: false,
            dispatch_generation: 0,
            responsible_for: None,
            replaced_listener: None,
        }
    }

    /// An outside input (HTTP request or notification) claims the trigger for one firing.
    pub fn claim_input_dispatch(&mut self, kind: TriggerInputKind) -> bool {
        let matches_kind = match kind {
            TriggerInputKind::Http => matches!(self.source, AgentTriggerSource::Http { .. }),
            TriggerInputKind::Notification => {
                matches!(self.source, AgentTriggerSource::Notification { .. })
            }
        };
        if !matches_kind || !self.enabled || self.dispatch_in_flight {
            return false;
        }
        self.dispatch_in_flight = true;
        self.dispatch_generation = self.dispatch_generation.wrapping_add(1);
        true
    }

    /// Whether the address still has the trigger's own id as its key, as kernels made it before
    /// row 2000. The id is no secret: it is a time and a number, and stands in command lines.
    pub fn address_is_guessable(&self) -> bool {
        matches!(&self.source, AgentTriggerSource::Http { ingress_id, .. } if *ingress_id == self.id)
    }

    /// The key in the address of an HTTP trigger; no other trigger has an address.
    pub fn address_key(&self) -> Option<&str> {
        match &self.source {
            AgentTriggerSource::Http { ingress_id, .. } => Some(ingress_id),
            _ => None,
        }
    }

    /// The full address of an HTTP trigger, as its owner copies it.
    pub fn address(&self) -> Option<String> {
        match &self.source {
            AgentTriggerSource::Http {
                ingress_id, port, ..
            } => Some(format!("http://127.0.0.1:{port}/{ingress_id}/")),
            _ => None,
        }
    }

    /// Gives the address a new key: the old address answers nobody afterwards, and the trigger
    /// says so until a request comes in through the new one. False without an address.
    pub fn renew_address_key(&mut self) -> bool {
        let AgentTriggerSource::Http { ingress_id, .. } = &mut self.source else {
            return false;
        };
        *ingress_id = new_address_key();
        self.last_error = Some(ADDRESS_IS_NEW.into());
        true
    }

    /// Leaves the key out, for whoever gets the trigger without being its agent's owner: without
    /// a key there is no address to copy.
    pub fn forget_address_key(&mut self) {
        if let AgentTriggerSource::Http { ingress_id, .. } = &mut self.source {
            ingress_id.clear();
        }
    }

    /// The gateway did not start. That the address is new stays said beside it: the owner may
    /// not have read it yet.
    pub fn mark_gateway_failed(&mut self, now_ms: u64, error: String) {
        let error = match self.last_error.as_deref() {
            Some(said) if said.starts_with(ADDRESS_IS_NEW) => format!("{ADDRESS_IS_NEW} {error}"),
            _ => error,
        };
        self.mark_failed(now_ms, error);
    }

    /// The gateway runs again: of a new address only that it is new stays said. True when
    /// something changed.
    pub fn mark_gateway_started(&mut self) -> bool {
        let failed = self.last_error.as_deref().is_some_and(|said| {
            said.len() > ADDRESS_IS_NEW.len() && said.starts_with(ADDRESS_IS_NEW)
        });
        if failed {
            self.last_error = Some(ADDRESS_IS_NEW.into());
        }
        failed
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_guessable_address(mut self) -> Self {
        if let AgentTriggerSource::Http { ingress_id, .. } = &mut self.source {
            ingress_id.clone_from(&self.id);
        }
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub fn responsible_for(&self) -> Option<&super::workflow_responsible::ResponsibleForWorkflow> {
        self.responsible_for.as_ref()
    }

    pub fn set_responsible_for(
        &mut self,
        workflow: super::workflow_responsible::ResponsibleForWorkflow,
        replaced: Option<ReplacedListener>,
    ) {
        self.responsible_for = Some(workflow);
        self.replaced_listener = replaced;
    }

    pub fn replaced_listener(&self) -> Option<&ReplacedListener> {
        self.replaced_listener.as_ref()
    }

    /// What the agent's own listener on this trigger's source was.
    pub fn listener(&self) -> ReplacedListener {
        ReplacedListener {
            prompt: self.prompt.clone(),
            enabled: self.enabled,
            busy_policy: self.busy_policy,
        }
    }

    pub fn change_owner(&mut self, old: &str, owner: &str) {
        if self.created_by_user_id.as_deref() == Some(old) {
            self.created_by_user_id = Some(owner.into());
        }
    }

    pub fn created_by_user_id(&self) -> Option<&str> {
        self.created_by_user_id.as_deref()
    }

    pub fn source(&self) -> &AgentTriggerSource {
        &self.source
    }

    pub fn busy_policy(&self) -> AgentTriggerBusyPolicy {
        self.busy_policy
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn fired(&self) -> u64 {
        self.fired
    }

    pub fn coalesced(&self) -> u64 {
        self.coalesced
    }

    pub fn last_fired_at_ms(&self) -> Option<u64> {
        self.last_fired_at_ms
    }

    pub fn last_outcome(&self) -> Option<AgentTriggerOutcome> {
        self.last_outcome
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn next_run_at_ms(&self) -> u64 {
        match &self.source {
            AgentTriggerSource::Schedule { next_run_at_ms, .. } => *next_run_at_ms,
            AgentTriggerSource::Http { .. } | AgentTriggerSource::Notification { .. } => u64::MAX,
        }
    }

    pub fn is_one_shot(&self) -> bool {
        matches!(
            self.source,
            AgentTriggerSource::Schedule {
                repeat: AgentTriggerRepeat::Once,
                ..
            }
        )
    }

    /// A repeating schedule that reached its max runs: it stays, shown done, and never fires again.
    pub fn done(&self) -> bool {
        match &self.source {
            AgentTriggerSource::Schedule {
                max_runs: Some(max_runs),
                ..
            } => self.fired >= *max_runs,
            _ => false,
        }
    }

    /// While the trigger's previous firing is still queued or running.
    pub fn overlap_policy(&self) -> Option<WorkflowScheduleOverlapPolicy> {
        match &self.source {
            AgentTriggerSource::Schedule { overlap_policy, .. } => Some(*overlap_policy),
            _ => None,
        }
    }

    pub fn dispatch_in_flight(&self) -> bool {
        self.dispatch_in_flight
    }

    pub fn claim_dispatch(&mut self, now_ms: u64) -> bool {
        if !matches!(self.source, AgentTriggerSource::Schedule { .. })
            || !self.enabled
            || self.done()
            || self.dispatch_in_flight
            || now_ms < self.next_run_at_ms()
        {
            return false;
        }
        self.dispatch_in_flight = true;
        self.dispatch_generation = self.dispatch_generation.wrapping_add(1);
        true
    }

    pub fn dispatch_generation(&self) -> u64 {
        self.dispatch_generation
    }

    pub fn matches_dispatch_claim(&self, generation: u64) -> bool {
        self.enabled && self.dispatch_in_flight && self.dispatch_generation == generation
    }

    /// A firing reached the agent. `steer_refusal` is set when a steer policy
    /// firing had to stay queued.
    pub fn mark_fired(
        &mut self,
        now_ms: u64,
        outcome: AgentTriggerOutcome,
        steer_refusal: Option<String>,
    ) {
        self.dispatch_in_flight = false;
        self.fired = self.fired.saturating_add(1);
        self.last_fired_at_ms = Some(now_ms);
        self.last_outcome = Some(outcome);
        self.last_error = steer_refusal;
        self.schedule_next_run(now_ms, 0);
    }

    pub fn defer_dispatch(&mut self, now_ms: u64) {
        self.dispatch_in_flight = false;
        self.schedule_next_run(now_ms, 1);
    }

    /// Releases this firing's in-memory claim when durable settlement fails,
    /// deferring a schedule past `now_ms` so the same occurrence is not re-fired at once.
    pub fn release_dispatch_claim(&mut self, generation: u64, now_ms: u64) -> bool {
        if !self.dispatch_in_flight || self.dispatch_generation != generation {
            return false;
        }
        self.defer_dispatch(now_ms);
        true
    }

    pub fn mark_coalesced(&mut self, now_ms: u64) {
        self.dispatch_in_flight = false;
        self.coalesced = self.coalesced.saturating_add(1);
        self.last_outcome = Some(AgentTriggerOutcome::Coalesced);
        self.schedule_next_run(now_ms, 0);
    }

    /// An occurrence joined this trigger's prompt that already waits in the queue.
    pub fn count_joined_occurrence(&mut self) {
        self.coalesced = self.coalesced.saturating_add(1);
        self.last_outcome = Some(AgentTriggerOutcome::Coalesced);
    }

    pub fn mark_failed(&mut self, now_ms: u64, error: String) {
        self.dispatch_in_flight = false;
        self.last_error = Some(error);
        self.schedule_next_run(now_ms, 1);
    }

    pub fn update(
        &mut self,
        busy_policy: Option<AgentTriggerBusyPolicy>,
        prompt: Option<String>,
        enabled: Option<bool>,
        now_ms: u64,
    ) {
        if let Some(busy_policy) = busy_policy {
            self.busy_policy = busy_policy;
        }
        if let Some(prompt) = prompt {
            self.prompt = prompt;
        }
        if let Some(enabled) = enabled {
            // A re-enabled schedule counts a full interval from now instead of
            // firing at once for the time it was off.
            if enabled && !self.enabled {
                if let AgentTriggerSource::Schedule {
                    trigger,
                    next_run_at_ms,
                    ..
                } = &mut self.source
                {
                    *next_run_at_ms = trigger.next_run_after_ms(now_ms).unwrap_or(u64::MAX);
                }
            }
            if !enabled {
                self.dispatch_in_flight = false;
                self.dispatch_generation = self.dispatch_generation.wrapping_add(1);
            }
            self.enabled = enabled;
        }
    }

    pub fn http_options(&self) -> Option<&super::AgentHttpOptions> {
        match &self.source {
            AgentTriggerSource::Http { options, .. } => Some(options),
            _ => None,
        }
    }

    /// What visitors' agents may use; none for a trigger no visitor can reach.
    pub fn visitor_access(&self) -> Option<VisitorAccess> {
        match &self.source {
            AgentTriggerSource::Http { visitor_access, .. } => Some(*visitor_access),
            _ => None,
        }
    }

    pub fn change_visitor_access(
        &mut self,
        changes: &std::collections::BTreeMap<String, bool>,
    ) -> Result<(), String> {
        match &mut self.source {
            AgentTriggerSource::Http { visitor_access, .. } => {
                *visitor_access = visitor_access.with(changes)?;
                Ok(())
            }
            _ => Err("only an HTTP trigger has visitors".to_string()),
        }
    }

    /// Records whether a notification trigger's source can reach this kernel; true when it changed.
    pub fn set_notification_source_available(&mut self, available: bool) -> bool {
        match &mut self.source {
            AgentTriggerSource::Notification {
                source_available, ..
            } if *source_available != available => {
                *source_available = available;
                true
            }
            _ => false,
        }
    }

    fn schedule_next_run(&mut self, now_ms: u64, minimum_delay_seconds: u64) {
        let AgentTriggerSource::Schedule {
            trigger,
            next_run_at_ms,
            ..
        } = &mut self.source
        else {
            return;
        };
        let earliest = now_ms.saturating_add(minimum_delay_seconds.saturating_mul(1_000));
        *next_run_at_ms = match trigger {
            WorkflowScheduleTrigger::Interval { every_seconds } => {
                // Advance along the existing schedule's grid, skipping missed beats. Delivery
                // latency must not shift every subsequent firing (including after a restart).
                let interval_ms = every_seconds.saturating_mul(1_000);
                let threshold = earliest.max(now_ms.saturating_add(1));
                let steps = threshold
                    .saturating_sub(*next_run_at_ms)
                    .div_ceil(interval_ms)
                    .max(1);
                next_run_at_ms.saturating_add(steps.saturating_mul(interval_ms))
            }
            // The trigger was validated at creation; a time beyond the calendar never comes.
            WorkflowScheduleTrigger::Cron { .. } => trigger
                .next_run_after_ms(now_ms)
                .map_or(u64::MAX, |next| next.max(earliest)),
        };
    }
}

pub const ADDRESS_IS_NEW: &str =
    "This address is new. Copy it again: programs that still use the old one are refused.";

/// The key in the address of an HTTP trigger: 256 random bits, safe in a URL. Whoever has the
/// address may use it; the kernel hands it to the owner of the trigger's agent only.
fn new_address_key() -> String {
    use base64::Engine as _;
    use rand::RngCore as _;
    let mut random = [0_u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut random);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random)
}

/// A session's triggers, serialized as `agent_triggers`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentTriggers(pub Vec<AgentTrigger>);

impl AgentTriggers {
    pub(super) fn install_update(&mut self, before: &Self, next: Self) {
        self.0.retain(|live| {
            !before.0.iter().any(|old| old.id == live.id)
                || next.0.iter().any(|new| new.id == live.id)
        });
        for mut trigger in next.0 {
            let old = before.0.iter().find(|old| old.id == trigger.id);
            if old == Some(&trigger) {
                continue;
            }
            if let Some(live) = self.0.iter_mut().find(|live| live.id == trigger.id) {
                if !trigger.enabled {
                    // A disabled trigger never holds an in-flight claim. Advance
                    // past any claim taken during the save so that firing skips.
                    trigger.dispatch_in_flight = false;
                    if old.is_some_and(|old| old.enabled) || live.dispatch_in_flight {
                        trigger.dispatch_generation = live.dispatch_generation.wrapping_add(1);
                    } else {
                        trigger.dispatch_generation = live.dispatch_generation;
                    }
                } else {
                    let touched_claim = old.is_none_or(|old| {
                        old.dispatch_in_flight != trigger.dispatch_in_flight
                            || old.dispatch_generation != trigger.dispatch_generation
                    });
                    if !touched_claim
                        || old
                            .is_some_and(|old| old.dispatch_generation != live.dispatch_generation)
                    {
                        trigger.dispatch_generation = live.dispatch_generation;
                        trigger.dispatch_in_flight = live.dispatch_in_flight;
                    }
                }
                *live = trigger;
            } else if old.is_none() {
                self.0.push(trigger);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Where an outside input to a trigger comes from; it names the quoted block in the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerInputKind {
    Http,
    Notification,
}

impl TriggerInputKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Notification => "notification",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTriggerDispatch {
    pub payload: Option<serde_json::Value>,
    pub input_kind: TriggerInputKind,
    pub claim_generation: u64,
    pub session_id: String,
    pub trigger_id: String,
    pub agent_id: String,
    pub prompt: String,
    pub busy_policy: AgentTriggerBusyPolicy,
    /// The firing is a workflow's responsible agent's: its prompt is the kernel's own text, and
    /// the occurrence's output is not quoted into it.
    pub responsible: bool,
    /// The notification occurrence this firing delivers; its prompt carries it so
    /// later occurrences of the same trigger can join that prompt while it waits.
    pub notification: Option<crate::session::QueuedNotification>,
    /// Who sent an HTTP request; the firing is recorded as theirs before it is submitted.
    pub sender: Option<crate::durable_state::trigger_visitors::VisitorSender>,
}
