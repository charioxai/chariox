//! A turn that ends on the provider's usage limit goes on when usage is back. The kernel alone
//! does it: the stop lives on the agent, the one-second scheduler fires it at the reset time, and a
//! restart finds it again on the agent. No agent has to be awake, or on another account, for it.

use super::agent_task_owner_resolution::OwnerTaskAction;
use super::usage_limit_pace::ResumePace;
use super::usage_limit_stop_transitions::{
    next_resume_at, transition, AfterLimit, LimitHit, StopEvent, StopOrigin,
};
use super::workflow_run_help::is_run_step;
use super::*;
use crate::agent::{UsageLimitStop, UsageLimitStopState};
use crate::config::UsageLimitResume;
use crate::durable_state::agent_lifecycle::ExecutionState;
use crate::local::UsageLimitStopAction as UsageLimitAction;

/// How long an urgent message waits for a resume that is already being sent, such as one that
/// starts its provider, before its sender gets the answer that it is still pending.
const RESUME_SEND_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

pub fn clock(at_ms: u64, owner_time_zone: Option<&str>) -> String {
    let Some(time) = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(at_ms as i64) else {
        return String::new();
    };
    if let Some(zone) = owner_time_zone
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .and_then(|raw| raw.parse::<chrono_tz::Tz>().ok())
    {
        let local = time.with_timezone(&zone);
        let now = chrono::Utc::now().with_timezone(&zone);
        let format = if local.date_naive() == now.date_naive() {
            "%H:%M"
        } else {
            "%b %-d %H:%M"
        };
        return local.format(format).to_string();
    }
    let format = if time.date_naive() == chrono::Utc::now().date_naive() {
        "%H:%M UTC"
    } else {
        "%b %-d %H:%M UTC"
    };
    time.format(format).to_string()
}

/// Why a resume is taken, which decides what the stop may be when the claim is made.
pub enum ResumeReason<'a> {
    /// The scheduler found this exact stop armed and due.
    Due(&'a UsageLimitStop),
    /// The same, with an urgent message waiting for the agent: it does not wait its turn.
    Urgent(&'a UsageLimitStop),
    /// A person chose to go on: whatever the stop says now, unless a resume already took it.
    Decided,
}

impl<'a> ResumeReason<'a> {
    fn claim(&self, now: u64) -> StopEvent<'a> {
        match self {
            Self::Due(selected) | Self::Urgent(selected) => StopEvent::ClaimDue { selected, now },
            Self::Decided => StopEvent::ClaimDecided { now },
        }
    }
}

fn refused(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "usage limit",
        message: message.into(),
    }
}

/// The accounts that agents stopped by a usage limit wait for, by provider family and profile id.
/// A stop can name them by another name of the provider or by the `default` alias.
pub fn waited_for_accounts(
    agents: &crate::agent::AgentServiceStore,
    profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    config: &crate::runtime::projection::DaemonConfigProjectionStore,
) -> std::collections::HashSet<(String, String)> {
    let mut accounts = std::collections::HashSet::new();
    for agent in agents.list_agents() {
        let Some(stop) = agent.usage_limit_stop().filter(|stop| {
            !agent.archived()
                && matches!(
                    stop.state,
                    UsageLimitStopState::Armed { .. } | UsageLimitStopState::Asking
                )
        }) else {
            continue;
        };
        let owner = crate::account_profile::provider_account_authority_owner_user_id(
            &config.snapshot(),
            agent.owner_user_id(),
        );
        if let Ok(profile) = profiles.get(&owner, &stop.provider, &stop.account_profile) {
            accounts.insert((profile.provider, profile.profile_id));
        }
    }
    accounts
}

impl KernelRuntimeOwnedState {
    /// A scheduled continuation waits for account capacity, not an owner action.
    pub fn task_usage_wait(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
    ) -> Option<String> {
        if task.state != ExecutionState::Blocked {
            return None;
        }
        let agent = self.agent_store.get_agent(&task.agent_id).ok()?;
        let stop = agent
            .usage_limit_stop()
            .filter(|stop| stop.prompt_id == task.prompt_id)?;
        match stop.state {
            UsageLimitStopState::Armed { at_ms } if at_ms <= crate::session::unix_epoch_ms() => {
                Some("Trying again in a moment".to_string())
            }
            UsageLimitStopState::Armed { at_ms } => {
                let verb = if stop.resumes_at_ms == Some(at_ms) {
                    "resumes at"
                } else {
                    "tries again at"
                };
                Some(format!(
                    "Waiting for usage, {verb} {}",
                    clock(at_ms, self.owner_time_zone().as_deref())
                ))
            }
            UsageLimitStopState::Resuming { .. } => Some("Trying again".to_string()),
            _ => None,
        }
    }

    pub fn usage_limit_profile_for(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile: &str,
    ) -> Option<crate::account_profile::ProviderAccountProfile> {
        let owner = crate::account_profile::provider_account_authority_owner_user_id(
            &self.config_projection.snapshot(),
            owner_user_id,
        );
        self.provider_account_profiles
            .get(&owner, provider, profile)
            .ok()
    }

    /// Whether the person chose Ask me: only they decide when a stopped agent goes on.
    pub fn person_decides_usage_stops(&self) -> bool {
        self.config_projection
            .snapshot()
            .user_config
            .agents
            .usage_limit_resume
            == Some(UsageLimitResume::Ask)
    }

    /// The usage stop that just ended the turn of `task` and left the task blocked, until it goes
    /// on or is declined. A resume the provider refuses again is the same stop, not a new one.
    pub fn fresh_usage_stop(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
    ) -> Option<UsageLimitStop> {
        if task.state != ExecutionState::Blocked || task.owner_action.is_some() {
            return None;
        }
        let agent = self.agent_store.get_agent(&task.agent_id).ok()?;
        agent
            .usage_limit_stop()
            .filter(|stop| {
                stop.prompt_id == task.prompt_id
                    && stop.refused == 0
                    && matches!(
                        stop.state,
                        UsageLimitStopState::Asking | UsageLimitStopState::Armed { .. }
                    )
            })
            .cloned()
    }

    pub fn usage_limit_profile(
        &self,
        agent: &crate::agent::AgentInstance,
        profile: &str,
    ) -> Option<crate::account_profile::ProviderAccountProfile> {
        self.usage_limit_profile_for(agent.owner_user_id(), agent.provider(), profile)
    }

    /// Reads or moves the pace of an owner's account `(provider, account_profile)`. An account the
    /// registry does not know keeps a pace under the name given for it.
    pub fn resume_pace_for<T>(
        &self,
        owner_user_id: &str,
        provider: &str,
        account_profile: &str,
        with: impl FnOnce(&mut ResumePace) -> T,
    ) -> T {
        let owner = crate::account_profile::provider_account_authority_owner_user_id(
            &self.config_projection.snapshot(),
            owner_user_id,
        );
        let account = self
            .provider_account_profiles
            .get(&owner, provider, account_profile)
            .ok()
            .map_or_else(
                || {
                    (
                        owner.clone(),
                        provider.to_string(),
                        account_profile.to_string(),
                    )
                },
                |profile| (owner.clone(), profile.provider, profile.profile_id),
            );
        with(
            self.usage_limit_paces
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(account)
                .or_default(),
        )
    }

    /// The account a resumed turn actually runs on: when the person chose ContinueOn to move the
    /// agent to another account (including `"default"` resolving to another profile), pace that
    /// target account rather than the old exhausted stop's account.
    pub fn resumed_account(
        &self,
        agent: &crate::agent::AgentInstance,
        stop: &UsageLimitStop,
    ) -> (String, String) {
        if agent.provider() != stop.provider {
            return (
                agent.provider().to_string(),
                agent.provider_account_profile().to_string(),
            );
        }
        let selected = agent.provider_account_profile();
        if selected == "default" {
            if let Some(profile) =
                self.usage_limit_profile_for(agent.owner_user_id(), agent.provider(), "default")
            {
                return (profile.provider, profile.profile_id);
            }
            return (stop.provider.clone(), stop.account_profile.clone());
        }
        (agent.provider().to_string(), selected.to_string())
    }

    pub fn usage_limit_capacity_is_back(
        &self,
        agent: &crate::agent::AgentInstance,
        stop: &UsageLimitStop,
        now: u64,
    ) -> bool {
        // The observation must follow the most recent refusal, not just the original stop.
        let after = match stop.state {
            UsageLimitStopState::Armed { at_ms } if stop.refused > 0 => {
                next_resume_at(0, stop.resumes_at_ms, stop.refused)
                    .map_or(stop.stopped_at_ms, |delay| at_ms.saturating_sub(delay))
            }
            _ => stop.stopped_at_ms,
        };
        self.usage_limit_profile(agent, &stop.account_profile)
            .is_some_and(|profile| {
                !profile.has_confirmed_exhaustion(agent.model().unwrap_or("default"), now)
                    && profile.usage_capacity_observed_after(agent.model(), after, now)
            })
    }

    /// A delivery acknowledgement identifies the account that actually took the prompt.
    /// Write the stop's end before completion can make the turn invisible to the scheduler.
    pub fn settle_usage_limit_on_delivery(
        &self,
        agent_id: &str,
        prompt_id: &str,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        let Some(stop) = agent.usage_limit_stop() else {
            return Ok(());
        };
        let account_label = self.account_label(&agent, run.account_profile());
        let event = StopEvent::Continued {
            account_label: &account_label,
        };
        let changed = self.agent_store.change_usage_limit_stop_durably(
            &self.durable_state_store,
            agent_id,
            |current| {
                let held = current
                    .usage_limit_stop()
                    .filter(|held| *held == stop && held.prompt_id != prompt_id)?;
                transition(Some(held), &event)
            },
        )?;
        if let Some(updated) = changed {
            let notice = event_notice(&event, None, None);
            self.notice_usage_limit_stop(&updated, &notice);
            self.close_usage_limit_decision(&updated, stop, notice)?;
            let _ = self.session_snapshot(agent.session_id());
        }
        Ok(())
    }

    fn notice_usage_limit_stop(&self, agent: &crate::agent::AgentInstance, notice: &str) {
        if !notice.is_empty() {
            self.record_internal_notice_for_agent(
                agent.session_id(),
                None,
                Some(agent.id()),
                self.attachment_store
                    .list_session_attachment_ids(agent.session_id()),
                notice,
            );
        }
    }
}

impl KernelRuntimeState {
    /// How the usage limit reached a turn, or `None` for a turn that did not end on it, a step of a
    /// workflow run (the run owns the step, so no stop continues it outside the run, whether or not
    /// a task was kept for it), or an agent whose worker owns the stop.
    fn usage_limit_hit(
        &self,
        agent: &crate::agent::AgentInstance,
        prompt: &crate::session::PromptQueueItem,
        failure: &crate::provider::TurnOutcome,
        now: u64,
    ) -> Option<LimitHit> {
        if failure.kind != crate::provider::TurnOutcomeKind::UsageLimit
            || agent.remote_execution().is_some()
            || agent.archived()
            || is_run_step(prompt)
            // Row 1273: a phone-call turn never arms an automatic continuation that could redial later.
            || self
                .owned
                .calls
                .agent_call_of(agent.session_id(), agent.id())
                .is_some()
        {
            return None;
        }
        // The person's own word wins: Automatic goes on by itself, an explicit Ask me never does.
        // Left at its default, the kernel goes on by itself unless the person has a choice to make
        // (an account with room, and no orchestrator above the agent owning the switch): a stop
        // with nothing to decide is status on the row, and it resumes at the reset.
        let automatic = match self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .agents
            .usage_limit_resume
        {
            Some(policy) => policy == UsageLimitResume::Automatic,
            None => !self
                .owned
                .usage_limit_card_wanted(agent, agent.provider_account_profile()),
        };
        Some(LimitHit {
            reset_at_ms: self
                .owned
                .usage_limit_profile(agent, agent.provider_account_profile())
                .and_then(|profile| profile.usage_limit_reset_at_ms(agent.model(), now))
                .or_else(|| crate::provider::usage_limit_reset_at_ms(&failure.reason, now)),
            automatic,
            now,
        })
    }

    /// The failed turn's line when the kernel resumes the usage-limit stop by itself.
    pub fn usage_limit_resume_notice(
        &self,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        failure: &crate::provider::TurnOutcome,
    ) -> Option<String> {
        let agent = self.owned.agent_store.get_agent(agent_id).ok()?;
        let hit = self.usage_limit_hit(&agent, prompt, failure, crate::session::unix_epoch_ms())?;
        let after = AfterLimit::of(agent.usage_limit_stop(), hit);
        let UsageLimitStopState::Armed { at_ms } = after.state else {
            return None;
        };
        let owner_tz = self.owned.owner_time_zone();
        let reset = (after.named_reset == Some(at_ms)).then(|| clock(at_ms, owner_tz.as_deref()));
        Some(failure.notice_resuming(reset.as_deref()))
    }

    /// The turn of `agent_id` ended on the provider's usage limit: records the stop on the agent
    /// and, when the person lets the kernel resume, arms it. Called while the stopped turn settles,
    /// so a parent that is told about it can read when it goes on.
    pub async fn record_usage_limit_stop(
        &self,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        failure: &crate::provider::TurnOutcome,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        let agent = owned.agent_store.get_agent(agent_id)?;
        if failure.kind == crate::provider::TurnOutcomeKind::UsageLimit
            && agent.remote_execution().is_none()
        {
            owned.resume_pace_for(
                agent.owner_user_id(),
                run.provider(),
                run.account_profile(),
                ResumePace::limited_again,
            );
        }
        let Some(hit) =
            self.usage_limit_hit(&agent, prompt, failure, crate::session::unix_epoch_ms())
        else {
            return Ok(());
        };
        let origin = StopOrigin {
            // The turn that failed now: a resumed task goes on under a new prompt each time.
            prompt_id: prompt.id().to_string(),
            provider: run.provider().to_string(),
            account_profile: run.account_profile().to_string(),
            account_label: owned.account_label(&agent, run.account_profile()),
        };
        self.apply_stop_event(
            agent_id,
            &StopEvent::Hit {
                origin: &origin,
                hit,
            },
        )
        .await?;
        Ok(())
    }

    /// A stop that cannot be recorded leaves the failed turn as it was: the person still sees it.
    pub async fn note_usage_limit_stop(
        &self,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        failure: &crate::provider::TurnOutcome,
        run: &crate::provider::RuntimeProviderRun,
    ) {
        if let Err(error) = self
            .record_usage_limit_stop(agent_id, prompt, failure, run)
            .await
        {
            tracing::warn!(agent_id, %error, "could not record a usage limit stop");
        }
    }

    /// The one owner of the stop: `event` moves it when the stop held at this moment accepts it
    /// (`transition`), checked and written under the agent store's lock, and only then is it told
    /// to the session and every client. `None` comes back, with nothing written, when the held
    /// stop does not accept the event, and so does the stop it held before.
    pub async fn apply_stop_event(
        &self,
        agent_id: &str,
        event: &StopEvent<'_>,
    ) -> Result<Option<AppliedStop>, DaemonError> {
        let mut before = None;
        let changed = self.owned.agent_store.change_usage_limit_stop_durably(
            &self.owned.durable_state_store,
            agent_id,
            |current| {
                if let StopEvent::Hit { origin, .. } = event {
                    if !current
                        .matches_usage_limit_profile(&origin.provider, &origin.account_profile)
                    {
                        return None;
                    }
                }
                let held = current.usage_limit_stop();
                let next = transition(held, event);
                if next.is_some() {
                    before = held.cloned();
                }
                next
            },
        )?;
        let Some(agent) = changed else {
            return Ok(None);
        };
        let owner_tz = self.owned.owner_time_zone();
        let notice = event_notice(event, agent.usage_limit_stop(), owner_tz.as_deref());
        if agent.usage_limit_stop().is_none() || agent.usage_limit_auto_resuming() {
            let _ = self.retract_all_failed_turn_notices_for_agent(agent.session_id(), agent.id());
        }
        if let StopEvent::Reset { selected, .. } = event {
            self.owned
                .close_usage_limit_decision(&agent, selected, notice.clone())?;
        }
        self.announce_usage_limit_stop(&agent, &notice).await?;
        Ok(Some(AppliedStop { before }))
    }

    /// Tells the session and every client of a stop that is already written.
    async fn announce_usage_limit_stop(
        &self,
        updated: &crate::agent::AgentInstance,
        notice: &str,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        owned.notice_usage_limit_stop(updated, notice);
        let _ = owned.session_snapshot(updated.session_id());
        self.sync_usage_limit_interaction(updated).await
    }

    /// The one-second scheduler: resumes every agent whose armed time has come, at its account's
    /// pace.
    /// Each send runs on its own task, since a provider that cannot start (a locked Vault) waits
    /// for the person and the scheduler must not wait with it; the handles are for tests.
    pub async fn tick_usage_limit_stops(
        &self,
        now: u64,
    ) -> Result<Vec<tokio::task::JoinHandle<()>>, DaemonError> {
        let mut sends = Vec::new();
        for agent in self.owned.agent_store.list_agents() {
            let Some(stop) = agent.usage_limit_stop().cloned() else {
                continue;
            };
            // An explicit "Ask me" stays the person's to decide at the reset: the stop and its
            // "Usage is back" decision stay until they choose Resume or Leave paused.
            if stop.state == UsageLimitStopState::Asking
                && stop.reset_reached(now)
                && !self.owned.usage_limit_resume_is_asked()
            {
                self.apply_stop_event(
                    agent.id(),
                    &StopEvent::Reset {
                        selected: &stop,
                        now,
                    },
                )
                .await?;
                continue;
            }
            // A decision a restart left without its reply channel is raised again. A board that
            // cannot take it (eight decisions pending) must not hold back another agent's resume.
            if let Err(error) = self.sync_usage_limit_interaction(&agent).await {
                crate::logging::warn_with_fields(
                    "daemon.usage_limit",
                    "could not raise the usage limit decision",
                    serde_json::json!({"agent_id": agent.id(), "error": error.to_string()}),
                );
            }
            if self.drop_stop_of_cancelled_task(&agent, &stop).await? {
                continue;
            }
            match stop.state {
                UsageLimitStopState::Armed { .. } => {
                    let Some(due) = self.due_usage_limit_stop(&agent, &stop, now).await? else {
                        continue;
                    };
                    let reason = if self.urgent_message_starts(&agent)? {
                        ResumeReason::Urgent(&due)
                    } else {
                        ResumeReason::Due(&due)
                    };
                    if let Some((taken, pace_gen)) = self.claim_resume(&agent, now, reason).await? {
                        sends.push(self.spawn_resume(agent, taken, now, pace_gen));
                    }
                }
                UsageLimitStopState::Resuming {
                    since_ms,
                    sent: false,
                } if !self.resume_is_being_sent(&agent) => {
                    // A kernel that went away took the resume. When it admitted the continuation
                    // first, that turn runs now or already ended, and sending again would repeat
                    // finished work; otherwise the resume is due now. The agent's own record of
                    // when its last turn started is the receipt: it is saved with the turn.
                    let admitted = self.agent_has_active_turn(&agent)
                        || agent
                            .last_prompt_sent_at_ms()
                            .is_some_and(|started_ms| started_ms >= since_ms);
                    if admitted {
                        let admitted_ms = agent
                            .last_prompt_sent_at_ms()
                            .unwrap_or(since_ms)
                            .max(since_ms);
                        self.mark_resume_sent(&agent, since_ms, admitted_ms, None)
                            .await;
                    } else {
                        self.apply_stop_event(
                            agent.id(),
                            &StopEvent::Lost {
                                selected: &stop,
                                now,
                            },
                        )
                        .await?;
                    }
                }
                UsageLimitStopState::Resuming { sent: true, .. }
                    if !self.agent_has_active_turn(&agent) =>
                {
                    // The turn it started ended without the limit, once it has run a while: the
                    // agent is back.
                    self.apply_stop_event(
                        agent.id(),
                        &StopEvent::Settle {
                            selected: &stop,
                            now,
                        },
                    )
                    .await?;
                }
                _ => {}
            }
        }
        Ok(sends)
    }

    /// The armed stop once usage is back: at its time, or before it when a newer reading of the
    /// account shows room. Then its time becomes now, so every stopped agent of the account shows
    /// the truth while it waits its turn, not the reset the provider named before.
    async fn due_usage_limit_stop(
        &self,
        agent: &crate::agent::AgentInstance,
        stop: &UsageLimitStop,
        now: u64,
    ) -> Result<Option<UsageLimitStop>, DaemonError> {
        let UsageLimitStopState::Armed { at_ms } = stop.state else {
            return Ok(None);
        };
        if at_ms <= now {
            return Ok(Some(stop.clone()));
        }
        if !self.owned.usage_limit_capacity_is_back(agent, stop, now) {
            return Ok(None);
        }
        let event = StopEvent::Reset {
            selected: stop,
            now,
        };
        Ok(self
            .apply_stop_event(agent.id(), &event)
            .await?
            .map(|_| UsageLimitStop {
                state: UsageLimitStopState::Armed { at_ms: now },
                ..stop.clone()
            }))
    }

    /// An urgent message waits for the agent, and its last resume was not refused: one that was
    /// (a locked Vault) is tried again at the normal pace.
    pub fn urgent_message_starts(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<bool, DaemonError> {
        if self.last_resume_failed(agent) {
            return Ok(false);
        }
        Ok(self
            .owned
            .durable_state_store
            .agent_idle_urgent_candidates(agent.session_id(), agent.id())?
            .iter()
            .any(|event| event.kind == "message"))
    }

    fn last_resume_failed(&self, agent: &crate::agent::AgentInstance) -> bool {
        self.owned
            .usage_limit_resume_failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(agent.id())
    }

    /// An urgent message reached an agent a usage limit stopped. When usage is back the agent goes
    /// on at once, and the message can join its turn. Returns whether the message can go to it now.
    /// The resume submits a prompt, which delivers messages: the boxed type ends that cycle.
    pub fn resume_for_urgent_message<'a>(
        &'a self,
        agent: &'a crate::agent::AgentInstance,
    ) -> futures_util::future::BoxFuture<'a, Result<bool, DaemonError>> {
        Box::pin(async move {
            // The scheduler can take the resume at the same moment: then its send decides, and one
            // it gave up is tried once more here.
            for _ in 0..2 {
                let agent = self.owned.agent_store.get_agent(agent.id())?;
                let now = crate::session::unix_epoch_ms();
                if let Some(stop) = agent.usage_limit_wait() {
                    if self.last_resume_failed(&agent) {
                        return Ok(false);
                    }
                    if let Some(due) = self.due_usage_limit_stop(&agent, stop, now).await? {
                        let taken = self
                            .claim_resume(&agent, now, ResumeReason::Urgent(&due))
                            .await?;
                        if let Some((taken, pace_gen)) = taken {
                            let _ = self.spawn_resume(agent.clone(), taken, now, pace_gen).await;
                        }
                    }
                }
                let ended = self.resume_send_ended(&agent).await;
                let has_turn = self.agent_has_active_turn(&agent);
                if has_turn || !ended {
                    return Ok(has_turn);
                }
                // The turn a sent resume started can be over by now. The agent then no longer waits
                // for usage, and the message starts its next turn like any other urgent one.
                if self
                    .owned
                    .agent_store
                    .get_agent(agent.id())?
                    .usage_limit_wait()
                    .is_none()
                {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    /// Waits until no resume of the agent is being sent. False when one still is after
    /// `RESUME_SEND_WAIT`.
    async fn resume_send_ended(&self, agent: &crate::agent::AgentInstance) -> bool {
        let ended = async {
            loop {
                let mut next = std::pin::pin!(self.owned.usage_limit_send_ended.notified());
                next.as_mut().enable();
                if !self.resume_is_being_sent(agent) {
                    return;
                }
                next.await;
            }
        };
        tokio::time::timeout(RESUME_SEND_WAIT, ended).await.is_ok()
    }

    /// The owner or an agent cancelled the task the stop belongs to (or its workflow ended it): the
    /// work is not theirs to go on with, so no resume starts it again. A task the failure itself
    /// cancelled, or one that never existed, still resumes.
    fn stopped_task_was_cancelled(
        &self,
        agent: &crate::agent::AgentInstance,
        stop: &UsageLimitStop,
    ) -> Result<bool, DaemonError> {
        Ok(self
            .owned
            .durable_state_store
            .agent_turn_task(agent.session_id(), agent.id(), &stop.prompt_id)?
            .is_some_and(|task| task.cancelled_on_purpose()))
    }

    /// Ends the stop when its task was cancelled on purpose, so nothing resumes it. Returns whether
    /// it did.
    async fn drop_stop_of_cancelled_task(
        &self,
        agent: &crate::agent::AgentInstance,
        stop: &UsageLimitStop,
    ) -> Result<bool, DaemonError> {
        if !self.stopped_task_was_cancelled(agent, stop)? {
            return Ok(false);
        }
        self.apply_stop_event(
            agent.id(),
            &StopEvent::Drop {
                prompt_id: &stop.prompt_id,
            },
        )
        .await?;
        Ok(true)
    }

    fn resume_is_being_sent(&self, agent: &crate::agent::AgentInstance) -> bool {
        self.owned
            .usage_limit_sends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(agent.id())
    }

    /// Whether the agent currently has an active running turn. Queued follow-up prompts held
    /// behind a usage-limit stop must not block automatic/manual resume or count as a resumed
    /// turn already admitted across restart.
    fn agent_has_active_turn(&self, agent: &crate::agent::AgentInstance) -> bool {
        let Ok(session) = self.owned.session_store.get_session(agent.session_id()) else {
            return false;
        };
        self.owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent.id())
            .is_some()
    }

    /// Takes the resume of a stopped agent: marks it as going on, so no other tick or decision
    /// sends it again, and returns the stop it took. A scheduled resume is held back until the
    /// kernel has not sent another for a while. The scheduler and a person's decision can arrive
    /// together, so there is one claim per agent and whoever finds it taken sends nothing.
    pub async fn claim_resume(
        &self,
        agent: &crate::agent::AgentInstance,
        now: u64,
        reason: ResumeReason<'_>,
    ) -> Result<Option<(UsageLimitStop, u64)>, DaemonError> {
        let claimed = self
            .owned
            .usage_limit_sends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(agent.id().to_string());
        if !claimed {
            return Ok(None);
        }
        let taken = self.take_claimed_resume(agent, now, reason).await;
        if !matches!(taken, Ok(Some(_))) {
            self.end_resume_send(agent);
        }
        taken
    }

    async fn take_claimed_resume(
        &self,
        agent: &crate::agent::AgentInstance,
        now: u64,
        reason: ResumeReason<'_>,
    ) -> Result<Option<(UsageLimitStop, u64)>, DaemonError> {
        // A person's own prompt is running: usage is back for it, or it ends the stop itself.
        if self.agent_has_active_turn(agent) {
            return Ok(None);
        }
        let current = self.owned.agent_store.get_agent(agent.id())?;
        let Some(current) = current
            .usage_limit_stop()
            .filter(|current| !matches!(current.state, UsageLimitStopState::Resuming { .. }))
            .cloned()
        else {
            return Ok(None);
        };
        if self.drop_stop_of_cancelled_task(agent, &current).await? {
            return Ok(None);
        }
        let (provider, account_profile) = self.owned.resumed_account(agent, &current);
        if matches!(reason, ResumeReason::Due(_))
            && !self.owned.resume_pace_for(
                agent.owner_user_id(),
                &provider,
                &account_profile,
                |pace| pace.lets_next_go(now),
            )
        {
            return Ok(None);
        }
        // The caller read the stop before it got here, and a person can cancel, or another claim
        // can move it on, until the write: the claim is an event the held stop accepts or refuses,
        // so a decision or a resume sent meanwhile is never overwritten and sent again.
        let Some(applied) = self
            .apply_stop_event(agent.id(), &reason.claim(now))
            .await?
        else {
            return Ok(None);
        };
        let pace_gen = self.owned.resume_pace_for(
            agent.owner_user_id(),
            &provider,
            &account_profile,
            |pace| pace.claimed(now),
        );
        crate::logging::info_with_fields(
            "daemon.usage_limit",
            "resuming a stopped agent",
            serde_json::json!({"agent_id": agent.id(), "now_ms": now}),
        );
        Ok(applied.before.map(|stop| (stop, pace_gen)))
    }

    pub fn end_resume_send(&self, agent: &crate::agent::AgentInstance) {
        self.owned
            .usage_limit_sends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(agent.id());
        self.owned.usage_limit_send_ended.notify_waiters();
    }

    /// Sends the continuation of the stop a claim at `since_ms` took.
    fn spawn_resume(
        &self,
        agent: crate::agent::AgentInstance,
        stop: UsageLimitStop,
        since_ms: u64,
        pace_gen: u64,
    ) -> tokio::task::JoinHandle<()> {
        let state = self.clone();
        tokio::spawn(async move { state.finish_resume(&agent, &stop, since_ms, pace_gen).await })
    }

    /// Sends the continuation. When it cannot be sent the stop the claim took is back for the next
    /// tick, and the pane says why once.
    async fn finish_resume(
        &self,
        agent: &crate::agent::AgentInstance,
        stop: &UsageLimitStop,
        since_ms: u64,
        pace_gen: u64,
    ) {
        let sent = self.send_resume(agent, stop).await;
        match sent {
            Ok(()) => {
                let admitted_ms = crate::session::unix_epoch_ms().max(since_ms);
                self.mark_resume_sent(agent, since_ms, admitted_ms, Some(pace_gen))
                    .await;
                self.owned
                    .usage_limit_resume_failures
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(agent.id());
            }
            Err(error) => {
                let is_exhausted = matches!(
                    error,
                    DaemonError::ProviderProfileRefused {
                        reason: crate::error::ProviderProfileRefusal::UsageExhausted,
                        ..
                    }
                );
                let (provider, account_profile) = self.owned.resumed_account(agent, stop);
                if is_exhausted {
                    self.owned.resume_pace_for(
                        agent.owner_user_id(),
                        &provider,
                        &account_profile,
                        ResumePace::limited_again,
                    );
                }
                if is_exhausted && matches!(stop.state, UsageLimitStopState::Armed { .. }) {
                    let now = crate::session::unix_epoch_ms().max(since_ms);
                    let reset_at_ms = self
                        .owned
                        .usage_limit_profile_for(agent.owner_user_id(), &provider, &account_profile)
                        .and_then(|profile| {
                            profile
                                .blocked_until(agent.model().unwrap_or("default"), now)
                                .flatten()
                                .or_else(|| profile.usage_limit_reset_at_ms(agent.model(), now))
                        })
                        .filter(|at| *at > now)
                        .or_else(|| {
                            crate::provider::usage_limit_reset_at_ms(&error.to_string(), now)
                                .filter(|at| *at > now)
                        });
                    crate::logging::info_with_fields(
                        "daemon.usage_limit",
                        "resume deferred while account is out of usage",
                        serde_json::json!({
                            "agent_id": agent.id(),
                            "reset_at_ms": reset_at_ms,
                            "error": error.to_string(),
                        }),
                    );
                    let event = StopEvent::DeferExhausted {
                        since_ms,
                        reset_at_ms,
                        now,
                    };
                    if let Err(store_error) = self.apply_stop_event(agent.id(), &event).await {
                        crate::logging::warn_with_fields(
                            "daemon.usage_limit",
                            "could not defer the stop of an exhausted resume",
                            serde_json::json!({"agent_id": agent.id(), "error": store_error.to_string()}),
                        );
                    }
                } else {
                    crate::logging::warn_with_fields(
                        "daemon.usage_limit",
                        "resume retained for the next tick",
                        serde_json::json!({"agent_id": agent.id(), "error": error.to_string()}),
                    );
                    let event = StopEvent::Retain {
                        since_ms,
                        restore: stop,
                    };
                    if let Err(store_error) = self.apply_stop_event(agent.id(), &event).await {
                        crate::logging::warn_with_fields(
                            "daemon.usage_limit",
                            "could not restore the stop of a refused resume",
                            serde_json::json!({"agent_id": agent.id(), "error": store_error.to_string()}),
                        );
                    }
                    self.note_resume_failure(agent, &error);
                }
            }
        }
        self.end_resume_send(agent);
    }

    /// Records that the resume claimed at `since_ms` was admitted, so a restart finds it sent.
    async fn mark_resume_sent(
        &self,
        agent: &crate::agent::AgentInstance,
        since_ms: u64,
        admitted_ms: u64,
        pace_gen: Option<u64>,
    ) {
        match self
            .apply_stop_event(agent.id(), &StopEvent::Sent { since_ms })
            .await
        {
            Ok(Some(AppliedStop { before: Some(stop) })) => {
                let (provider, account_profile) = self.owned.resumed_account(agent, &stop);
                self.owned.resume_pace_for(
                    agent.owner_user_id(),
                    &provider,
                    &account_profile,
                    |pace| pace.went_on(admitted_ms, pace_gen),
                );
            }
            // The turn met a new limit, or ended, before this was written.
            Ok(_) => {}
            Err(error) => crate::logging::warn_with_fields(
                "daemon.usage_limit",
                "could not record a sent resume",
                serde_json::json!({"agent_id": agent.id(), "error": error.to_string()}),
            ),
        }
    }

    /// Says once, in the agent's pane, why the kernel could not resume it, such as a locked Vault.
    fn note_resume_failure(&self, agent: &crate::agent::AgentInstance, error: &DaemonError) {
        let first = self
            .owned
            .usage_limit_resume_failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(agent.id().to_string());
        if first {
            let reason = crate::provider::sanitize_provider_diagnostic(&error.to_string());
            self.owned.record_internal_notice_for_agent(
                agent.session_id(),
                None,
                Some(agent.id()),
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(agent.session_id()),
                format!("Could not resume yet: {reason}. Trying again."),
            );
        }
    }

    /// The same task goes on when it has one that is waiting on the stop; otherwise the agent gets a
    /// kernel prompt in the same conversation. A cancel by the owner or an agent can land after the
    /// resume was claimed, so it is checked again here and once more right before the prompt is
    /// admitted; the claim stays held until this returns.
    async fn send_resume(
        &self,
        agent: &crate::agent::AgentInstance,
        stop: &UsageLimitStop,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        if self.drop_stop_of_cancelled_task(agent, stop).await? {
            return Ok(());
        }
        let task = owned.durable_state_store.agent_turn_task(
            agent.session_id(),
            agent.id(),
            &stop.prompt_id,
        )?;
        let for_a_guest = task.as_ref().is_some_and(|task| task.for_a_guest);
        if let Some(task) = task.filter(|task| task.state == ExecutionState::Blocked) {
            return self
                .try_resolve_agent_task_owner_action(&task, OwnerTaskAction::Resume)
                .await;
        }
        let attachment = self.ensure_agent_message_attachment(agent.session_id(), agent)?;
        let mut prompt = crate::session::PromptQueueItem::new(
            format!(
                "{}{}-{}",
                crate::session::USAGE_RESUME_PROMPT_PREFIX,
                agent.id(),
                crate::session::unix_epoch_ms()
            ),
            &attachment,
            agent.id(),
            "[Chariox usage resume] Trying again after the provider usage limit pause. Continue the work you were doing when it stopped. Do not repeat completed work.",
            crate::session::PromptStatus::Queued,
        );
        if for_a_guest {
            let guest = crate::session::PromptWriter::Guest;
            prompt.mark_written_by(guest, crate::session::unix_epoch_ms());
        }
        if self.drop_stop_of_cancelled_task(agent, stop).await? {
            return Ok(());
        }
        let mut submission = self
            .submit_prepared_prompt_with_queue_policy(
                crate::app::KernelPreparedPromptSubmission {
                    session_id: agent.session_id().to_string(),
                    prompt,
                    force_queue: false,
                    refresh_projection: true,
                },
                true,
            )
            .await?;
        if let Some(dispatch) = submission.dispatch.take() {
            self.spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(dispatch) = submission.remote_dispatch.take() {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
        Ok(())
    }

    /// The person's choice on the stripe, or an agent's call for an agent below it.
    pub async fn resolve_usage_limit_stop(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
        caller_agent_id: Option<&str>,
        action: UsageLimitAction,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let owned = &self.owned;
        let agent = owned.ensure_agent_owner(agent_id, caller_user_id, "resolve usage limit")?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        // An agent no usage limit stopped may have a blocked task: the same words settle it.
        let Some(stop) = agent.usage_limit_stop().cloned() else {
            Box::pin(self.resolve_blocked_task_command(&agent, caller_agent_id, action)).await?;
            return owned.agent_store.get_agent(agent_id);
        };
        // An agent above may arm unless the person explicitly chose Ask me.
        let automatic = !owned.person_decides_usage_stops();
        let arms = matches!(
            action,
            UsageLimitAction::ResumeWhenBack | UsageLimitAction::ContinueOn { .. }
        );
        // The decision is the person's under Ask me; an agent may only take back an armed resume.
        if caller_agent_id.is_some() && arms && !automatic {
            return Err(refused("the person chose Ask me for usage limits"));
        }
        let now = crate::session::unix_epoch_ms();
        match action {
            UsageLimitAction::ResumeWhenBack => {
                if self.owned.usage_limit_capacity_is_back(&agent, &stop, now) {
                    self.resume_stopped_agent_now(&agent, now).await?;
                } else if matches!(stop.state, UsageLimitStopState::Armed { .. }) {
                    // Repeating Resume preserves the already scheduled time.
                } else if matches!(
                    stop.state,
                    UsageLimitStopState::Asking | UsageLimitStopState::Declined
                ) {
                    let at_ms =
                        next_resume_at(stop.stopped_at_ms, stop.resumes_at_ms, stop.refused)
                            // An explicit decision starts another cycle after automatic retries ended.
                            .or_else(|| next_resume_at(stop.stopped_at_ms, stop.resumes_at_ms, 0))
                            .ok_or_else(|| refused("the kernel has no time to resume at"))?
                            .max(now);
                    self.decide_usage_limit_stop(
                        agent_id,
                        &StopEvent::Arm {
                            shown: &stop,
                            at_ms,
                        },
                    )
                    .await?;
                } else {
                    return Err(refused("this stop is already going on"));
                }
            }
            UsageLimitAction::NotNow | UsageLimitAction::Cancel => {
                if !matches!(
                    stop.state,
                    UsageLimitStopState::Asking | UsageLimitStopState::Armed { .. }
                ) {
                    return Err(refused("this stop is not waiting for a decision"));
                }
                self.decide_usage_limit_stop(agent_id, &StopEvent::Decline { shown: &stop })
                    .await?;
            }
            UsageLimitAction::ContinueOn { account_profile } => {
                if !matches!(
                    stop.state,
                    UsageLimitStopState::Asking
                        | UsageLimitStopState::Armed { .. }
                        | UsageLimitStopState::Declined
                ) {
                    return Err(refused("this stop is already going on"));
                }
                self.update_agent_profile_with_selections(
                    session_id,
                    agent_id,
                    caller_user_id,
                    super::agent_profile_owned_state::AgentProfileSelections {
                        provider: None,
                        account_profile: Some(account_profile),
                        model: None,
                        effort: None,
                        service_tier: None,
                        continue_limit: Some(stop),
                    },
                    super::SettingsContext::person(),
                )
                .await?;
                let agent = owned.agent_store.get_agent(agent_id)?;
                if !self
                    .resume_stopped_agent_now_if_claimed(&agent, now)
                    .await?
                    && agent.remote_execution().is_none()
                {
                    self.spawn_idle_local_prompt_queue_promotion(session_id, agent_id)?;
                }
            }
        }
        owned.agent_store.get_agent(agent_id)
    }

    /// Stores a person's decision on the stop they were shown. A resume the scheduler claimed since
    /// then, or a stop that changed some other way, has moved the stop on, and the decision is
    /// refused rather than written over it.
    pub async fn decide_usage_limit_stop(
        &self,
        agent_id: &str,
        decision: &StopEvent<'_>,
    ) -> Result<(), DaemonError> {
        self.apply_stop_event(agent_id, decision)
            .await?
            .map(|_| ())
            .ok_or_else(|| refused("the stop changed while the decision was made; read it again"))
    }

    /// Resumes without waiting for the pace: a person asked for it.
    pub async fn resume_stopped_agent_now(
        &self,
        agent: &crate::agent::AgentInstance,
        now: u64,
    ) -> Result<(), DaemonError> {
        let _ = self.resume_stopped_agent_now_if_claimed(agent, now).await?;
        Ok(())
    }

    async fn resume_stopped_agent_now_if_claimed(
        &self,
        agent: &crate::agent::AgentInstance,
        now: u64,
    ) -> Result<bool, DaemonError> {
        if let Some((taken, pace_gen)) =
            self.claim_resume(agent, now, ResumeReason::Decided).await?
        {
            self.spawn_resume(agent.clone(), taken, now, pace_gen);
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

/// What a stop event changed: the stop the agent held before it.
pub struct AppliedStop {
    pub before: Option<UsageLimitStop>,
}

/// The stop owns the displayed time. The settled outcome keeps the provider's
/// reason for history and agents following the turn.
fn usage_limit_card_reason(stop: &UsageLimitStop, owner_time_zone: Option<&str>) -> String {
    let account = &stop.account_label;
    match stop.state {
        UsageLimitStopState::Armed { at_ms } => {
            let action = if stop.resumes_at_ms == Some(at_ms) {
                "Goes on at"
            } else {
                "Next try at"
            };
            format!(
                "Usage is over on {account}. {action} {}.",
                clock(at_ms, owner_time_zone)
            )
        }
        _ => format!("Usage is over on {account}."),
    }
}

/// The line the session gets when `event` moved the stop to `stop`; empty for a move that is not news.
/// Only the first usage-over stop is announced; retries ("still limited"), arming, resets, and
/// continuations stay silent so the conversation never accumulates a second usage line.
fn event_notice(
    event: &StopEvent<'_>,
    stop: Option<&UsageLimitStop>,
    owner_time_zone: Option<&str>,
) -> String {
    let Some(stop) = stop else {
        return String::new();
    };
    match event {
        StopEvent::Hit { .. } if stop.refused == 0 => {
            usage_limit_card_reason(stop, owner_time_zone)
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod row2950_tests {
    use super::*;

    fn sample_stop(refused: u32, at_ms: u64) -> UsageLimitStop {
        UsageLimitStop {
            prompt_id: "p1".into(),
            provider: "codex".into(),
            account_profile: "work".into(),
            account_label: "Work".into(),
            stopped_at_ms: at_ms.saturating_sub(60_000),
            resumes_at_ms: Some(at_ms),
            refused,
            state: UsageLimitStopState::Armed { at_ms },
        }
    }

    #[test]
    fn row2950_a_refused_reset_leaves_only_a_retry_time() {
        let at_ms = 1_798_462_260_000;
        let mut stop = sample_stop(1, at_ms);
        stop.resumes_at_ms = Some(at_ms - 60_000);
        assert_eq!(
            usage_limit_card_reason(&stop, None),
            format!("Usage is over on Work. Next try at {}.", clock(at_ms, None))
        );
    }

    #[test]
    fn row2950_a_scheduled_try_is_not_a_provider_reset() {
        let at_ms = 1_798_462_260_000;
        let origin = StopOrigin {
            prompt_id: "p1".into(),
            provider: "codex".into(),
            account_profile: "work".into(),
            account_label: "Work".into(),
        };
        for (reset_at_ms, action) in [(Some(at_ms), "Goes on at"), (None, "Next try at")] {
            let mut stop = sample_stop(0, at_ms);
            stop.resumes_at_ms = reset_at_ms;
            let hit = LimitHit {
                reset_at_ms,
                automatic: true,
                now: stop.stopped_at_ms,
            };
            let notice = event_notice(
                &StopEvent::Hit {
                    origin: &origin,
                    hit,
                },
                Some(&stop),
                None,
            );
            assert_eq!(
                notice,
                format!("Usage is over on Work. {action} {}.", clock(at_ms, None))
            );
        }
    }

    #[test]
    fn row2950_usage_limit_notices_are_plain_words_without_kernel_or_premature_usage_back() {
        let at_ms = 1_798_462_260_000; // 2026-12-28 12:51 UTC
        let origin = StopOrigin {
            prompt_id: "p1".into(),
            provider: "codex".into(),
            account_profile: "work".into(),
            account_label: "Work".into(),
        };
        let limit_hit = LimitHit {
            reset_at_ms: Some(at_ms),
            automatic: true,
            now: at_ms - 60_000,
        };
        let hit_stop = sample_stop(0, at_ms);
        let hit = event_notice(
            &StopEvent::Hit {
                origin: &origin,
                hit: limit_hit,
            },
            Some(&hit_stop),
            None,
        );
        assert_eq!(
            hit,
            format!("Usage is over on Work. Goes on at {}.", clock(at_ms, None))
        );
        assert!(
            !hit.to_ascii_lowercase().contains("kernel"),
            "must not say 'kernel': {hit}"
        );

        let again_stop = sample_stop(1, at_ms);
        let again = event_notice(
            &StopEvent::Hit {
                origin: &origin,
                hit: limit_hit,
            },
            Some(&again_stop),
            None,
        );
        assert!(
            again.is_empty(),
            "still-limited retry must not add a second notice below usage-over: {again}"
        );

        let armed = event_notice(
            &StopEvent::Arm {
                shown: &hit_stop,
                at_ms,
            },
            Some(&hit_stop),
            None,
        );
        assert!(
            armed.is_empty(),
            "arming must not add a second notice: {armed}"
        );

        let deferred = event_notice(
            &StopEvent::DeferExhausted {
                since_ms: at_ms - 60_000,
                reset_at_ms: Some(at_ms),
                now: at_ms - 30_000,
            },
            Some(&again_stop),
            None,
        );
        assert!(
            deferred.is_empty(),
            "defer-exhausted retry must not add a second notice: {deferred}"
        );

        let reset = event_notice(
            &StopEvent::Reset {
                selected: &hit_stop,
                now: at_ms,
            },
            Some(&hit_stop),
            None,
        );
        assert!(
            reset.is_empty(),
            "reset must stay hidden (work simply goes on): {reset}"
        );

        let continued = event_notice(
            &StopEvent::Continued {
                account_label: "Work",
            },
            None,
            None,
        );
        assert!(
            continued.is_empty(),
            "continued must stay hidden (work simply goes on): {continued}"
        );

        let card_armed = usage_limit_card_reason(&hit_stop, None);
        assert!(card_armed.starts_with("Usage is over on Work. Goes on at "));
        assert!(!card_armed.to_ascii_lowercase().contains("kernel"));

        let card_asking = usage_limit_card_reason(
            &UsageLimitStop {
                state: UsageLimitStopState::Asking,
                resumes_at_ms: None,
                ..hit_stop
            },
            None,
        );
        assert_eq!(card_asking, "Usage is over on Work.");
    }
}
