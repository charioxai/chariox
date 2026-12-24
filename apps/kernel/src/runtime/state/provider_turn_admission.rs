//! Hold accepted turns in their normal durable prompt queues while memory is short.
use super::*;
use crate::runtime::cpu_attribution::{CpuScope, CpuSubsystem};
use crate::runtime::process_resources::LaunchAdmission;
use crate::session::{PromptQueueItem, RuntimeSession};

const PROVIDER_MEMORY_WAIT: &str = "provider_memory_wait";
const HELD_TURN_MEMORY_STABILITY: Duration = Duration::from_secs(1);
const ACTIVE_PROVIDER_ADMISSION_INTERVAL: Duration = Duration::from_millis(250);
const IDLE_PROVIDER_ADMISSION_INTERVAL: Duration = Duration::from_secs(2);

pub(super) fn provider_memory_wait_error(message: String) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "wait for provider memory",
        code: PROVIDER_MEMORY_WAIT.into(),
        message,
        retryable: true,
    }
}

pub(super) fn provider_memory_wait_reason(error: &DaemonError) -> Option<&str> {
    match error {
        DaemonError::RelayTransport { code, message, .. } if code == PROVIDER_MEMORY_WAIT => {
            Some(message)
        }
        _ => None,
    }
}

impl KernelRuntimeOwnedState {
    pub(super) fn hold_queued_provider_turn(
        &self,
        session: &RuntimeSession,
        agent_id: &str,
        head: &PromptQueueItem,
    ) -> Result<bool, DaemonError> {
        let Some(reason) = self.prompt_state_owner.queued_provider_launch_wait(head) else {
            return Ok(false);
        };
        if self
            .prompt_state_owner
            .note_provider_launch_wait(session, agent_id, head.id(), &reason)
        {
            self.mirror_prompt_owner_agent_state(session.id(), agent_id)?;
        }
        Ok(true)
    }
}

impl KernelRuntimeState {
    pub(crate) fn sample_provider_turn_pressure(&self, admission: &LaunchAdmission) -> bool {
        let _cpu = CpuScope::enter(CpuSubsystem::Pollers);
        let short = admission.provider_memory_is_short();
        let owner = &self.owned.prompt_state_owner;
        match (short, owner.provider_launch_wait().is_some()) {
            (true, false) => {
                let machine = self.owned.config_projection.snapshot().machine_name();
                let reason = machine.map_or_else(
                    || "Waiting for memory on this machine".into(),
                    |name| format!("Waiting for memory on {name}"),
                );
                owner.set_provider_launch_wait(Some(reason));
            }
            (false, true) => owner.set_provider_launch_wait(None),
            _ => {}
        }
        short
    }

    pub(crate) async fn run_provider_turn_admission(&self) {
        let admission = LaunchAdmission::default();
        self.run_provider_turn_admission_with(|| self.sample_provider_turn_pressure(&admission))
            .await;
    }

    pub(super) async fn run_provider_turn_admission_with(
        &self,
        mut sample_pressure: impl FnMut() -> bool,
    ) {
        let mut next_worker_retry = tokio::time::Instant::now();
        let mut memory_available_since = None;
        let waiter_notify = self
            .owned
            .prompt_state_owner
            .provider_launch_waiter_notify()
            .clone();
        loop {
            let memory_short = sample_pressure();
            let mut resume_local = true;
            if self.owned.publication_activation.is_active() {
                let now = tokio::time::Instant::now();
                let retry_workers = now >= next_worker_retry;
                if retry_workers {
                    next_worker_retry = now + Duration::from_secs(1);
                }
                // A replacement can briefly release its old process memory while it
                // rebuilds its state. Resume held turns only after headroom persists.
                resume_local = if self
                    .owned
                    .prompt_state_owner
                    .provider_launch_wait()
                    .is_none()
                {
                    now.duration_since(*memory_available_since.get_or_insert(now))
                        >= HELD_TURN_MEMORY_STABILITY
                } else {
                    memory_available_since = None;
                    false
                };
                self.owned
                    .prompt_state_owner
                    .set_held_provider_turns_ready(resume_local);
                for (session_id, agent_id) in
                    self.owned.prompt_state_owner.provider_launch_waiters()
                {
                    let Ok(agent) = self.owned.agent_store.get_agent(&agent_id) else {
                        continue;
                    };
                    if agent.remote_execution().is_some() {
                        if retry_workers {
                            let state = self.clone();
                            tokio::spawn(async move {
                                if let Err(error) = state
                                    .spawn_next_queued_remote_prompt(&session_id, &agent_id)
                                    .await
                                {
                                    tracing::warn!(%error, %session_id, %agent_id, "Could not advance a remote turn waiting for memory");
                                }
                            });
                        }
                    } else if resume_local
                        && !self
                            .owned
                            .prompt_state_owner
                            .has_idle_queue_promotion(&session_id, &agent_id)
                    {
                        if sample_pressure() {
                            memory_available_since = None;
                            resume_local = false;
                            continue;
                        }
                        // This Room can wait indefinitely on a Vault card. Its
                        // promotion claim stays local to the detached task.
                        if let Err(error) =
                            self.spawn_idle_local_prompt_queue_promotion(&session_id, &agent_id)
                        {
                            tracing::warn!(%error, %session_id, %agent_id, "Could not advance a local turn waiting for memory");
                        }
                    }
                }
            }
            // Register the waiter notification before inspecting the flags so
            // a waiter or memory wait added concurrently never misses a wake.
            let notified = waiter_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let has_waiters = self.owned.prompt_state_owner.has_provider_launch_waiters();
            let memory_wait_active = memory_short
                || self
                    .owned
                    .prompt_state_owner
                    .provider_launch_wait()
                    .is_some();
            let sleep_duration = if memory_wait_active
                || has_waiters
                || (self.owned.publication_activation.is_active() && !resume_local)
            {
                ACTIVE_PROVIDER_ADMISSION_INTERVAL
            } else {
                IDLE_PROVIDER_ADMISSION_INTERVAL
            };
            if sleep_duration == IDLE_PROVIDER_ADMISSION_INTERVAL {
                tokio::select! {
                    _ = tokio::time::sleep(sleep_duration) => {}
                    _ = &mut notified => {}
                }
            } else {
                tokio::time::sleep(sleep_duration).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::test_support::LocalRouterTestHarness;
    use crate::local::{AttachToSessionRequest, LocalDaemonRequest, LocalDaemonResponse};
    use crate::session::{PromptStatus, PromptSubmissionOutcome, SessionAgentDefaults};

    const WAIT: &str = "Waiting for memory on builder";

    #[test]
    fn existing_provider_backlog_puts_people_first_when_memory_becomes_short() {
        let harness = LocalRouterTestHarness::new();
        let LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } = harness
            .dispatch(LocalDaemonRequest::CreateSession(
                harness.fixture_session_request("provider-existing-backlog"),
            ))
            .unwrap()
        else {
            panic!("expected a Room");
        };
        let runtime = harness.runtime_state();
        let owner = &runtime.owned.prompt_state_owner;
        let turn = |source: &str, text: &str| {
            PromptQueueItem::new(text, "attachment-1", agent.id(), text, PromptStatus::Queued)
                .with_source_attribution(source, crate::session::DEFAULT_LOCAL_USER_ID)
        };
        owner
            .submit_prepared_prompt(&session, turn("agent:fixture", "active"), false)
            .unwrap();
        for (source, text) in [
            ("agent:fixture", "automated one"),
            ("terminal:person", "person one"),
            ("agent:fixture", "automated two"),
            ("terminal:person", "person two"),
        ] {
            owner
                .submit_prepared_prompt(&session, turn(source, text), false)
                .unwrap();
        }
        let head = owner.state_parts(&session, agent.id()).1[0].clone();
        assert_eq!(head.prompt(), "automated one");
        owner.set_provider_launch_wait(Some(WAIT.into()));
        owner
            .complete_active_prompt_only(&session, agent.id())
            .unwrap();
        assert!(runtime
            .owned
            .hold_queued_provider_turn(&session, agent.id(), &head)
            .unwrap());

        let persisted = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        let queued = persisted.queued_prompts_for_agent(agent.id()).unwrap();
        assert_eq!(
            queued
                .iter()
                .map(PromptQueueItem::prompt)
                .collect::<Vec<_>>(),
            ["person one", "person two", "automated one", "automated two"],
        );
        assert!(queued
            .iter()
            .all(|prompt| prompt.launch_wait() == Some(WAIT)));
    }

    async fn offer_leased_prompt(
        worker: &KernelRuntimeState,
        leased: &crate::execution_lease::LeasedAgent,
        home_prompt_id: &str,
    ) -> Result<(String, crate::session::PromptSubmissionOutcome), DaemonError> {
        use crate::transport::relay_peer::{RelayAgentExecutionProfile, RemoteGitTurnContext};
        worker
            .submit_relay_leased_prompt(
                &leased.id,
                RelayAgentExecutionProfile {
                    provider: leased.provider.clone(),
                    account_profile: leased.account_profile.clone(),
                    model: leased.model.clone(),
                    effort: leased.effort.clone(),
                    service_tier: None,
                },
                None,
                "Worker turn",
                "",
                Vec::new(),
                None,
                Some(RemoteGitTurnContext {
                    home_session_id: "home-session".into(),
                    home_agent_id: "home-agent".into(),
                    home_prompt_id: home_prompt_id.into(),
                    home_turn_id: home_prompt_id.into(),
                    source_attachment_id: None,
                    workspace_live_sync_mode: None,
                    prompt_origin: None,
                    external_provider: None,
                    external_provider_session_id: None,
                    external_provider_turn_id: None,
                    prompt_summary: "Worker turn".into(),
                }),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
                Default::default(),
            )
            .await
    }

    #[tokio::test]
    async fn provider_turn_admission_for_a_leased_worker_waits_before_provider_launch() {
        use crate::transport::relay_peer::LeasedPromptReceiptPhase;

        let (worker, leased) =
            super::super::leased_agent_deadline_tests::worker_with_leased_agent();
        let home_prompt_id = "home-prompt-waiting-for-memory";
        let owner = &worker.owned.prompt_state_owner;
        owner.set_provider_launch_wait(Some(WAIT.into()));
        let outcome = offer_leased_prompt(&worker, &leased, home_prompt_id)
            .await
            .unwrap_err();
        assert_eq!(provider_memory_wait_reason(&outcome), Some(WAIT));
        assert!(worker.owned.provider_store.list_runs().is_empty());

        let receipt = worker
            .query_relay_leased_prompt_receipt(&leased.id, home_prompt_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(receipt.phase, LeasedPromptReceiptPhase::WaitingForMemory);
        assert_eq!(receipt.home_prompt_id, home_prompt_id);
        assert_eq!(
            receipt.execution_lease_id.as_deref(),
            Some(leased.lease_id.as_str())
        );
        assert!(receipt.worker_provider_run_id.is_empty());
    }

    /// Row 1890: a stop closes the receipt of a prompt that waits for memory, so a copy of it that
    /// is still on its way starts nothing.
    #[tokio::test]
    async fn a_stopped_leased_prompt_that_waited_for_memory_is_not_admitted_later() {
        use crate::transport::relay_peer::{LeasedPromptReceiptPhase, LeasedPromptRejection};

        let (worker, leased) =
            super::super::leased_agent_deadline_tests::worker_with_leased_agent();
        let home_prompt_id = "home-prompt-stopped-while-waiting";
        let owner = &worker.owned.prompt_state_owner;
        owner.set_provider_launch_wait(Some(WAIT.into()));
        offer_leased_prompt(&worker, &leased, home_prompt_id)
            .await
            .unwrap_err();

        let stopped = worker
            .cancel_relay_leased_prompt(&leased.id, home_prompt_id, "no-run")
            .await
            .unwrap_err();
        assert!(stopped.is_no_active_prompt(), "{stopped}");
        owner.set_provider_launch_wait(None);
        offer_leased_prompt(&worker, &leased, home_prompt_id)
            .await
            .expect_err("a stopped prompt is not admitted");
        assert!(worker.owned.provider_store.list_runs().is_empty());
        assert_eq!(
            worker
                .query_relay_leased_prompt_receipt(&leased.id, home_prompt_id)
                .await
                .unwrap()
                .unwrap()
                .phase,
            LeasedPromptReceiptPhase::AdmissionRejected(LeasedPromptRejection::NotReceived)
        );
    }

    #[test]
    fn provider_turn_admission_holds_cold_local_turns_and_preserves_person_priority() {
        let harness = LocalRouterTestHarness::new();
        let LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } = harness
            .dispatch(LocalDaemonRequest::CreateSession(
                harness
                    .fixture_session_request("provider-turn-admission")
                    .with_agent_defaults(SessionAgentDefaults::new("dev-stub")),
            ))
            .unwrap()
        else {
            panic!("expected a Room");
        };
        let attach = |client_id: &str| {
            let LocalDaemonResponse::SessionAttached { attachment, .. } = harness
                .dispatch(LocalDaemonRequest::AttachToSession(
                    AttachToSessionRequest {
                        session_id: session.id().into(),
                        client_id: client_id.into(),
                        capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
                    },
                ))
                .unwrap()
            else {
                panic!("expected an attachment");
            };
            attachment
        };
        let automatic = attach("agent:fixture");
        let person = attach("terminal:person");
        let state = harness.runtime_state();
        let owner = &state.owned.prompt_state_owner;
        owner.set_provider_launch_wait(Some(WAIT.into()));
        for (attachment, text) in [(automatic, "automatic"), (person, "person")] {
            let response = harness
                .dispatch(LocalDaemonRequest::SubmitPrompt(
                    crate::local::SubmitPromptRequest {
                        session_id: session.id().into(),
                        attachment_id: attachment.id().into(),
                        target_agent_id: Some(agent.id().into()),
                        prompt: text.into(),
                        attachments: Vec::new(),
                    },
                ))
                .unwrap();
            let LocalDaemonResponse::PromptSubmitted {
                outcome: PromptSubmissionOutcome::Queued { prompt },
                ..
            } = response
            else {
                panic!("a cold turn should wait when memory is short");
            };
            let room = state.owned.session_store.get_session(session.id()).unwrap();
            let (_, queued) = owner.state_parts(&room, agent.id());
            let admitted = queued.iter().find(|item| item.id() == prompt.id()).unwrap();
            assert_eq!(admitted.launch_wait(), Some(WAIT));
        }
        state
            .recover_queue_head_after_restart(session.id(), agent.id())
            .unwrap();
        owner.set_provider_launch_wait(None);
        state
            .recover_queue_head_after_restart(session.id(), agent.id())
            .unwrap();
        assert!(state
            .owned
            .provider_store
            .get_run_for_agent(session.id(), agent.id())
            .is_none());
        assert_eq!(
            owner.provider_launch_waiters(),
            vec![(session.id().into(), agent.id().into())]
        );
        let persisted = state.owned.session_store.get_session(session.id()).unwrap();
        let restarted = crate::runtime::prompt_state::PromptStateOwner::default();
        restarted.restore_session_state(&persisted);
        let (active, queued) = restarted.state_parts(&persisted, agent.id());
        assert!(active.is_none());
        assert_eq!(
            queued
                .iter()
                .map(PromptQueueItem::prompt)
                .collect::<Vec<_>>(),
            ["person", "automatic"]
        );
        assert!(queued
            .iter()
            .all(|prompt| prompt.launch_wait() == Some(WAIT)));
        let mut admitted = queued[0].clone();
        admitted.set_status(PromptStatus::Running);
        assert_eq!(admitted.launch_wait(), None);
    }

    #[test]
    fn idle_provider_turn_admission_backs_off_and_wakes_immediately_for_waiter() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let harness = LocalRouterTestHarness::new();
        let runtime = harness.runtime_state().clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        rt.block_on(async move {
            let samples = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&samples);
            let task_runtime = runtime.clone();
            let handle = tokio::spawn(async move {
                task_runtime
                    .run_provider_turn_admission_with(move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                        false
                    })
                    .await;
            });

            // Pass the 1 s initial stability window so the loop enters steady idle.
            tokio::task::yield_now().await;
            for _ in 0..8 {
                tokio::time::advance(Duration::from_millis(250)).await;
                tokio::task::yield_now().await;
            }
            let baseline = samples.load(Ordering::SeqCst);

            // Over 10 s of idle with no waiters or pressure, the loop ticks every 2 s (5x), not 4 Hz (40x).
            for _ in 0..40 {
                tokio::time::advance(Duration::from_millis(250)).await;
                tokio::task::yield_now().await;
            }
            let idle_ticks = samples.load(Ordering::SeqCst) - baseline;
            assert!(
                (4..=6).contains(&idle_ticks),
                "idle admission loop should tick at ~0.5 Hz instead of 4 Hz (observed {idle_ticks} ticks in 10 s)"
            );

            // Advance one short step into the current 2 s idle sleep, then set a
            // provider launch wait and verify it wakes immediately without waiting 2 s.
            tokio::time::advance(Duration::from_millis(250)).await;
            tokio::task::yield_now().await;
            let before_wake = samples.load(Ordering::SeqCst);
            runtime
                .owned
                .prompt_state_owner
                .set_provider_launch_wait(Some(WAIT.into()));
            tokio::time::advance(Duration::from_millis(1)).await;
            tokio::task::yield_now().await;
            assert!(
                samples.load(Ordering::SeqCst) > before_wake,
                "admission loop must wake immediately when memory wait becomes active"
            );

            handle.abort();
            let _ = handle.await;
        });
        drop(rt);
        drop(harness);
    }
}
