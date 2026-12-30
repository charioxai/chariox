//! Hold accepted turns in their normal durable prompt queues while memory is short.
use super::*;
use crate::runtime::cpu_attribution::{CpuScope, CpuSubsystem};
use crate::runtime::process_resources::LaunchAdmission;
use crate::session::{PromptQueueItem, RuntimeSession};

pub const PROVIDER_MEMORY_WAIT: &str = "provider_memory_wait";
pub const HELD_TURN_MEMORY_STABILITY: Duration = Duration::from_secs(1);
pub const ACTIVE_PROVIDER_ADMISSION_INTERVAL: Duration = Duration::from_millis(250);
pub const IDLE_PROVIDER_ADMISSION_INTERVAL: Duration = Duration::from_secs(2);

pub fn provider_memory_wait_error(message: String) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "wait for provider memory",
        code: PROVIDER_MEMORY_WAIT.into(),
        message,
        retryable: true,
    }
}

pub fn provider_memory_wait_reason(error: &DaemonError) -> Option<&str> {
    match error {
        DaemonError::RelayTransport { code, message, .. } if code == PROVIDER_MEMORY_WAIT => {
            Some(message)
        }
        _ => None,
    }
}

impl KernelRuntimeOwnedState {
    pub fn hold_queued_provider_turn(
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
    pub fn sample_provider_turn_pressure(&self, admission: &LaunchAdmission) -> bool {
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

    pub async fn run_provider_turn_admission(&self) {
        let admission = LaunchAdmission::default();
        self.run_provider_turn_admission_with(|| self.sample_provider_turn_pressure(&admission))
            .await;
    }

    pub async fn run_provider_turn_admission_with(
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
                    if self.owned.agent_moves.agent_paused(&agent_id) {
                        continue;
                    }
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
