// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11: outside principals never join a Room.
use super::*;
use crate::durable_state::agent_lifecycle::outside::Mutation;
use crate::local::*;
pub mod activity;
pub mod open_decisions;
pub mod question;

pub fn is_outside_event_request(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::SubscribeEvents(_)
            | LocalDaemonRequest::UnsubscribeEvents(_)
            | LocalDaemonRequest::GetEventSubscription(_)
            | LocalDaemonRequest::ListNotificationSources(_)
            | LocalDaemonRequest::ListEvents(_)
            | LocalDaemonRequest::WaitEvents(_)
            | LocalDaemonRequest::AckEvents(_)
    )
}
/// The longest one wait holds a request; a longer `timeout_ms` is refused, and the CLI refuses a longer `--timeout` before sending it.
pub const MAX_WAIT_MS: u64 = 540_000;
pub const OUTSIDE_WAIT_SHUTDOWN_GRACE: Duration = Duration::from_millis(500);

/// Tracks in-flight outside event waits through their final socket write so
/// shutdown wakes and drains active waits promptly without sleeping when idle.
#[derive(Clone, Default)]
pub struct OutsideWaitTracker {
    pub active: Arc<std::sync::atomic::AtomicUsize>,
    pub drained: Arc<tokio::sync::Notify>,
    pub stopping: Arc<tokio::sync::Notify>,
}

#[derive(Debug)]
pub struct OutsideWaitGuard {
    pub active: Arc<std::sync::atomic::AtomicUsize>,
    pub drained: Arc<tokio::sync::Notify>,
}

impl Drop for OutsideWaitGuard {
    fn drop(&mut self) {
        if self
            .active
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel)
            == 1
        {
            self.drained.notify_waiters();
        }
    }
}

impl OutsideWaitTracker {
    pub fn track(&self) -> OutsideWaitGuard {
        self.active
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        OutsideWaitGuard {
            active: Arc::clone(&self.active),
            drained: Arc::clone(&self.drained),
        }
    }

    pub fn notify_stopping(&self) {
        self.stopping.notify_waiters();
    }

    pub async fn wait_until_drained(&self, timeout: Duration) {
        if self.active.load(std::sync::atomic::Ordering::Acquire) == 0 {
            return;
        }
        let _ = tokio::time::timeout(timeout, async {
            loop {
                let notified = self.drained.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.active.load(std::sync::atomic::Ordering::Acquire) == 0 {
                    return;
                }
                notified.await;
            }
        })
        .await;
    }
}
/// Notification sources reach a grant's own part only, through the gateway.
pub fn source_not_available() -> DaemonError {
    crate::durable_state::agent_lifecycle::outside::refused("source not available")
}
impl KernelRuntimeState {
    pub fn subscribe_outside_part(
        &self,
        id: &str,
        home: bool,
        targets: Vec<EventTarget>,
    ) -> Result<(), DaemonError> {
        let _mutation = self.owned.begin_managed_activity_mutation();
        let baseline = self.owned.outside_run_state_baseline(&targets);
        let open_decisions = self.owned.outside_open_decisions(&targets);
        self.outside_store().outside_mutate(Mutation::Subscribe {
            id: id.into(),
            home,
            targets,
            baseline,
            open_decisions,
        })
    }
    pub fn outside_store(&self) -> &DurableKernelStateStore {
        &self.owned.durable_state_store
    }

    pub fn validate_event_targets(
        &self,
        targets: &[EventTarget],
        owner: Option<&str>,
    ) -> Result<(), DaemonError> {
        if targets.is_empty() || targets.len() > 1024 {
            return Err(crate::durable_state::agent_lifecycle::outside::refused(
                "follow 1–1024 event targets",
            ));
        }
        let config = self.owned.config_projection.snapshot();
        for target in targets {
            if target.kernel != config.daemon_id {
                return Err(crate::durable_state::agent_lifecycle::outside::refused(
                    "event parts accept only targets on this kernel",
                ));
            }
            let session = self.owned.session_store.get_session(&target.session_id).map_err(|_| crate::durable_state::agent_lifecycle::outside::refused("event target session was not found; use ListSessions to choose a session ID"))?;
            if !owner.is_some_and(|owner| self.is_room_member(&session, owner)) {
                return Err(crate::durable_state::agent_lifecycle::outside::refused(
                    "event target session is not owned by this user",
                ));
            }
            if session.status() == crate::session::SessionStatus::Ended {
                return Err(crate::durable_state::agent_lifecycle::outside::refused(
                    "session ended; follow another session",
                ));
            }
            if let Some(agent) = &target.agent_id {
                let agent = self.owned.agent_store.get_agent(agent).map_err(|_| crate::durable_state::agent_lifecycle::outside::refused("event target agent was not found; use GetSessionState to choose an agent ID"))?;
                if agent.session_id() != session.id() {
                    return Err(crate::durable_state::agent_lifecycle::outside::refused(
                        "event target agent is not in that session",
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn outside_part_request(
        &self,
        id: &str,
        home: bool,
        owner: Option<&str>,
        request: &LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let store = self.outside_store();
        match request {
            LocalDaemonRequest::SubscribeEvents(request) => {
                if !request.sources.is_empty() {
                    return Err(source_not_available());
                }
                self.validate_event_targets(&request.targets, owner)?;
                self.subscribe_outside_part(id, home, request.targets.clone())?;
                self.outside_subscription_response(id)
            }
            LocalDaemonRequest::UnsubscribeEvents(request) => {
                if !request.sources.is_empty() {
                    return Err(source_not_available());
                }
                if request.all != request.targets.is_empty() {
                    return Err(crate::durable_state::agent_lifecycle::outside::refused(
                        "unsubscribe needs targets or --all",
                    ));
                }
                store.outside_mutate(Mutation::Unsubscribe {
                    id: id.into(),
                    targets: request.targets.clone(),
                    all: request.all,
                    reason: "cancelled".into(),
                })?;
                self.outside_subscription_response(id)
            }
            LocalDaemonRequest::GetEventSubscription(_) => self.outside_subscription_response(id),
            LocalDaemonRequest::ListNotificationSources(_) => {
                let owner = owner.ok_or_else(|| {
                    crate::durable_state::agent_lifecycle::outside::refused(
                        "grant revoked or expired",
                    )
                })?;
                Ok(LocalDaemonResponse::NotificationSources {
                    sources: self.followable_notification_sources(owner)?,
                })
            }
            LocalDaemonRequest::ListEvents(request) => {
                self.outside_list_response(id, request.since, request.limit)
            }
            LocalDaemonRequest::WaitEvents(request) => {
                self.outside_list_response(id, request.since, request.limit)
            }
            LocalDaemonRequest::AckEvents(request) => {
                store.outside_mutate(Mutation::Ack {
                    id: id.into(),
                    cursor: request.cursor,
                })?;
                Ok(LocalDaemonResponse::EventsAcknowledged {
                    cursor: request.cursor,
                })
            }
            _ => Err(crate::durable_state::agent_lifecycle::outside::refused(
                "not an outside event request",
            )),
        }
    }
    pub fn outside_subscription_response(
        &self,
        id: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        // A grant that has not subscribed yet follows nothing; it is told so, not refused.
        let mut subscription = match self.outside_store().outside_part(id)? {
            Some(part) => part.subscription(),
            None => EventSubscription {
                subscription_id: id.into(),
                targets: Vec::new(),
                sources: Vec::new(),
                kernels: Vec::new(),
                acknowledged_cursor: 0,
                ended: None,
            },
        };
        subscription.sources = self.followed_notification_sources(id)?;
        Ok(LocalDaemonResponse::EventSubscription { subscription })
    }
    /// How many targets and notification sources the inbox `id` follows; zero before it subscribed.
    pub fn outside_follow_count(&self, id: &str) -> Result<usize, DaemonError> {
        let targets = self
            .outside_store()
            .outside_part(id)?
            .map_or(0, |part| part.targets.len());
        Ok(targets + self.followed_notification_sources(id)?.len())
    }
    /// The targets an earlier live grant of the same owner follows, for `grant` to take over.
    /// Another owner's grant, an ended or unknown one and one that follows nothing answer alike
    /// where the answer would otherwise tell who holds what: the caller is sent to follow by hand.
    pub fn takeover_targets(
        &self,
        grant: &str,
        like: &str,
    ) -> Result<Vec<EventTarget>, DaemonError> {
        use crate::durable_state::agent_lifecycle::outside::refused;
        if like == grant {
            return Err(refused(
                "--like names an earlier grant, not the one you hold",
            ));
        }
        let mine = self.event_source_owner(grant);
        if mine.is_none() || self.event_source_owner(like) != mine {
            return Err(refused(
                "no live grant of yours has that id: its follows ended with it. Follow the targets with chariox events subscribe --kernel K --session S [--agent A] (chariox access list shows your live grants)",
            ));
        }
        match self.outside_store().outside_part(like)? {
            Some(part) if !part.targets.is_empty() && part.ended.is_none() => Ok(part.targets),
            _ => Err(refused(
                "that grant follows no targets to take over: follow them with chariox events subscribe --kernel K --session S [--agent A]",
            )),
        }
    }
    /// A wait or a list on an inbox that follows nothing and holds nothing unread would only answer
    /// empty, for the whole timeout or for ever: refuse it at once and say how to follow. An ended
    /// inbox still answers with its ending, and unread records are still read.
    pub fn refuse_when_following_nothing(
        &self,
        id: &str,
        since: Option<u64>,
    ) -> Result<(), DaemonError> {
        let store = self.outside_store();
        let ended = store
            .outside_part(id)?
            .is_some_and(|part| part.ended.is_some());
        if ended || self.outside_follow_count(id)? > 0 {
            return Ok(());
        }
        match store.outside_list(id, since, 1)? {
            Ok(unread) if unread.events.is_empty() => {
                Err(crate::durable_state::agent_lifecycle::outside::follows_nothing())
            }
            _ => Ok(()),
        }
    }
    pub fn outside_list_response(
        &self,
        id: &str,
        since: Option<u64>,
        limit: usize,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        match self.outside_store().outside_list(id, since, limit)? {
            Ok(batch) => Ok(LocalDaemonResponse::EventsListed {
                events: batch.events,
                next_cursor: batch.next_cursor,
                oldest_cursor: batch.oldest_cursor,
                timed_out: false,
            }),
            Err(oldest_cursor) => Ok(LocalDaemonResponse::EventsCursorExpired { oldest_cursor }),
        }
    }
    pub fn track_outside_wait(&self) -> OutsideWaitGuard {
        self.owned.outside_waits.track()
    }
    pub async fn outside_wait(
        &self,
        id: &str,
        request: &WaitEventsRequest,
        grant: Option<&str>,
        lifetime: Option<&crate::runtime::command::TerminalLifetime>,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        if request.timeout_ms > MAX_WAIT_MS {
            return Err(crate::durable_state::agent_lifecycle::outside::refused(
                "a wait lasts at most 540 s: send timeout_ms of 540000 or less",
            ));
        }
        let _active = self.track_outside_wait();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(request.timeout_ms);
        loop {
            if lifetime.is_some_and(|lifetime| !lifetime.is_live()) {
                return Err(crate::durable_state::agent_lifecycle::outside::refused(
                    "event wait disconnected",
                ));
            }
            if let Some(grant) = grant {
                if !self.event_source_alive(grant) {
                    self.outside_store().outside_mutate(Mutation::Unsubscribe {
                        id: id.into(),
                        targets: vec![],
                        all: true,
                        reason: "grant_ended".into(),
                    })?;
                    return self.outside_ended_response(id)?.ok_or_else(|| {
                        crate::durable_state::agent_lifecycle::outside::refused(
                            "subscription ending receipt is missing",
                        )
                    });
                }
            }
            if let Some(ending) = self.outside_ended_response(id)? {
                return Ok(ending);
            }
            let response = self.outside_list_response(id, request.since, request.limit)?;
            // Shutdown interrupts this wait, while its retained subscription
            // remains live. An early interruption is not a timeout.
            if self.kernel_access_stopping() {
                return match response {
                    LocalDaemonResponse::EventsListed { ref events, .. } if events.is_empty() => {
                        Err(crate::durable_state::agent_lifecycle::outside::refused(
                            "kernel is shutting down; retry event wait after restart",
                        ))
                    }
                    other => Ok(other),
                };
            }
            match response {
                LocalDaemonResponse::EventsListed {
                    events,
                    next_cursor,
                    oldest_cursor,
                    ..
                } if events.is_empty() => {
                    if tokio::time::Instant::now() >= deadline {
                        return Ok(LocalDaemonResponse::EventsListed {
                            events,
                            next_cursor,
                            oldest_cursor,
                            timed_out: true,
                        });
                    }
                }
                _ => return Ok(response),
            }
            let wake = self.owned.outside_waits.stopping.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            if self.kernel_access_stopping() {
                continue;
            }
            tokio::select! {
                () = wake => {}
                () = tokio::time::sleep_until(
                    deadline.min(tokio::time::Instant::now() + Duration::from_millis(100)),
                ) => {}
            }
        }
    }
}

impl KernelRuntimeOwnedState {
    pub fn publish_outside_steer(
        &self,
        session_id: &str,
        agent_id: &str,
        steer_id: &str,
    ) -> Result<(), DaemonError> {
        self.durable_state_store.outside_publish(
            session_id,
            Some(agent_id),
            OutsideEventValue::Steer {
                steer_id: steer_id.into(),
            },
            "steer delivered",
            EventRefs::default(),
        )
    }

    pub fn publish_outside_interaction(
        &self,
        session_id: &str,
        interaction: &crate::session::RuntimeInteraction,
        phase: InteractionPhase<'_>,
    ) -> Result<(), DaemonError> {
        self.publish_interaction_change(session_id, interaction, phase, true)
    }

    /// [`Self::publish_outside_interaction`] for a card that leaves this kernel life only to be
    /// restored by the next (a hot reload hand-over): its followers' card has not ended, so the
    /// person's cards source is not told it did.
    pub fn publish_outside_interaction_until_restored(
        &self,
        session_id: &str,
        interaction: &crate::session::RuntimeInteraction,
        phase: InteractionPhase<'_>,
    ) -> Result<(), DaemonError> {
        self.publish_interaction_change(session_id, interaction, phase, false)
    }

    pub fn publish_interaction_change(
        &self,
        session_id: &str,
        interaction: &crate::session::RuntimeInteraction,
        phase: InteractionPhase<'_>,
        card_ends: bool,
    ) -> Result<(), DaemonError> {
        if !super::provider_stall::listed_with_cards(interaction) {
            return Ok(());
        }
        // A decision an ancestor agent holds is not listed to the user; it is listed when it
        // reaches the user, in the room agent's panel.
        if matches!(&phase, InteractionPhase::Pending(pending) if pending.holder != super::DecisionHolder::User)
        {
            return Ok(());
        }
        // The person's cards source hears of the same card: its followers on any machine.
        if card_ends || matches!(phase, InteractionPhase::Pending(_)) {
            self.queue_person_card(session_id, interaction, &phase);
        }
        let (value, summary) = self.outside_interaction_value(interaction, phase);
        self.durable_state_store.outside_publish(
            session_id,
            interaction
                .shown_in_agent_id()
                .or_else(|| interaction.agent_id()),
            value,
            &summary,
            EventRefs {
                interaction_id: Some(interaction.id().into()),
                ..Default::default()
            },
        )
    }

    /// The event body and summary an outside caller gets for a decision: its
    /// question when a holder may answer it, otherwise a pointer to the owner.
    pub fn outside_interaction_value(
        &self,
        interaction: &crate::session::RuntimeInteraction,
        phase: InteractionPhase<'_>,
    ) -> (OutsideEventValue, String) {
        let summary = match &phase {
            InteractionPhase::Recovered(_, reason) => *reason,
            _ => "decision closed",
        };
        let (state, pending) = match phase {
            InteractionPhase::Resolved(resolution) | InteractionPhase::Recovered(resolution, _) => {
                return (
                    OutsideEventValue::Interaction {
                        state: EventInteractionState::Resolved,
                        pointer: None,
                        question: None,
                        resolution: Some(resolution),
                        shown_in: interaction.shown_in_agent_id().map(str::to_owned),
                    },
                    summary.into(),
                )
            }
            InteractionPhase::Pending(pending) => (EventInteractionState::Pending, pending),
        };
        if pending.person_only(interaction).is_none() {
            return (
                OutsideEventValue::Interaction {
                    state,
                    pointer: None,
                    question: Some(Box::new(question::event_question(interaction))),
                    resolution: None,
                    shown_in: interaction.shown_in_agent_id().map(str::to_owned),
                },
                interaction.title().unwrap_or("interaction").into(),
            );
        }
        let passkey = pending.passkey_prompt.as_deref();
        let kernel = self.config_projection.snapshot().daemon_id;
        let kind = match passkey.map(|prompt| prompt.kind) {
            Some(PasskeyPromptKind::AccessGrant) => "access_grant",
            Some(PasskeyPromptKind::AccessExtension) => "access_extension",
            Some(PasskeyPromptKind::Sudo) => "sudo",
            Some(PasskeyPromptKind::CriticalApproval) => "critical_approval",
            Some(PasskeyPromptKind::VaultSecret) => "vault_secret",
            Some(PasskeyPromptKind::AppInstall) => "app_install",
            None if interaction.provider_login_is_human_only() => "provider_login",
            None => "critical_approval",
        };
        let expires_at = passkey.map_or_else(
            || {
                crate::session::unix_epoch_ms().saturating_add(
                    interaction
                        .timeout_sec()
                        .unwrap_or(600)
                        .saturating_mul(1000),
                )
            },
            |prompt| prompt.expires_at_ms,
        );
        let pointer = EventApprovalPointer {
            approval_id: interaction.id().into(),
            kind: kind.into(),
            one_line: format!(
                "Approval pending on kernel {kernel}. Open Chariox there and answer its approval popup."
            ),
            kernel,
            link: None,
            expires_at,
        };
        (
            OutsideEventValue::Interaction {
                state,
                pointer: Some(pointer),
                question: None,
                resolution: None,
                shown_in: interaction.shown_in_agent_id().map(str::to_owned),
            },
            "owner approval".into(),
        )
    }
}

/// What an interaction event reports: the open decision, whose class decides
/// between a question and a pointer, or how it ended.
pub enum InteractionPhase<'a> {
    Pending(&'a super::PendingInteraction),
    Resolved(EventResolution),
    Recovered(EventResolution, &'a str),
}

impl InteractionPhase<'_> {
    /// Closed without an answer: the asker went away or a newer decision replaced it.
    pub fn cancelled() -> Self {
        Self::Resolved(EventResolution {
            via: EventResolutionVia::Cancelled,
            choice_id: None,
        })
    }
}

impl KernelRuntimeState {
    pub fn mark_app_pumps_stopped(&self) {
        let control = self.app_control();
        control.wake_pump().stop();
        control.validation_pump().stop();
        control.event_pump().stop();
    }

    pub async fn wait_app_pumps_stopped(&self) {
        let control = self.app_control();
        tokio::join!(
            control.wake_pump().wait_idle(),
            control.validation_pump().wait_idle(),
            control.event_pump().wait_idle(),
        );
    }

    /// The stop's first step, before anything it awaits: a provider launched
    /// while the stop waits here, or in a later stage the shutdown deadline cuts
    /// off, would never reach the cleanup that ends providers.
    pub async fn begin_shutdown(&self) {
        self.owned.provider_store.stop_launches_for_shutdown();
        self.mark_app_pumps_stopped();
        let device = self.owned.device.clone();
        let _ = tokio::task::spawn_blocking(move || device.stop_camera_preview()).await;
        self.beat_deadline_clock_for_shutdown();
        self.finish_outside_waits_on_shutdown().await;
    }

    pub async fn finish_outside_waits_on_shutdown(&self) {
        let _ = self.end_kernel_access_for_shutdown().unwrap_or_else(|_| {
            crate::logging::error_with_fields(
                "kernel.events",
                "could not commit grant endings during shutdown",
                serde_json::json!({}),
            );
            0
        });
        self.owned.outside_waits.notify_stopping();
        // The socket boundary keeps admitted waits alive through their final write.
        self.owned
            .outside_waits
            .wait_until_drained(OUTSIDE_WAIT_SHUTDOWN_GRACE)
            .await;
    }
    pub fn outside_ended_response(
        &self,
        id: &str,
    ) -> Result<Option<LocalDaemonResponse>, DaemonError> {
        let Some(part) = self.outside_store().outside_part(id)? else {
            return Ok(None);
        };
        let Some(reason) = part.ended else {
            return Ok(None);
        };
        let at_ms = part.ended_at_ms.ok_or_else(|| {
            crate::durable_state::agent_lifecycle::outside::refused(
                "subscription ending receipt is corrupt",
            )
        })?;
        let config = self.owned.config_projection.snapshot();
        let event = OutsideEvent {
            cursor: part.latest,
            kernel: config.daemon_id,
            machine: config.host_machine_id,
            session_id: String::new(),
            agent_id: None,
            value: OutsideEventValue::SubscriptionEnded {
                reason: reason.clone(),
            },
            summary: reason,
            at_ms,
            refs: Default::default(),
        };
        Ok(Some(LocalDaemonResponse::EventsListed {
            events: vec![event],
            next_cursor: part.latest,
            oldest_cursor: part.floor + 1,
            timed_out: false,
        }))
    }
}
