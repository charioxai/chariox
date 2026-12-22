//! MP-08 / MP-09 / MP-10 / MP-11: one lifecycle sweep runs at a time. A sweep reads the whole task
//! ledger, and every settled turn, prompt dispatch and Room change asks for one, so asking while a sweep
//! runs only marks that it must run once more instead of starting another. Peer outcome delivery
//! passes run one at a time the same way, apart from the sweep.
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Running,
    RunningAskedAgain,
}

#[derive(Clone, Default)]
pub(super) struct SweepFlight {
    phase: Arc<Mutex<Phase>>,
    #[cfg(test)]
    idle: Arc<tokio::sync::Notify>,
    #[cfg(test)]
    runs: Arc<std::sync::atomic::AtomicUsize>,
}

impl SweepFlight {
    fn phase(&self) -> std::sync::MutexGuard<'_, Phase> {
        self.phase.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the caller must run the sweep; otherwise the running one runs again.
    pub(super) fn ask(&self) -> Option<SweepRun> {
        let mut phase = self.phase();
        if *phase == Phase::Idle {
            *phase = Phase::Running;
            return Some(SweepRun {
                flight: self.clone(),
                finished: false,
            });
        }
        *phase = Phase::RunningAskedAgain;
        None
    }

    #[cfg(test)]
    pub(super) fn record_run(&self) {
        self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(super) fn runs(&self) -> usize {
        self.runs.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(test)]
    fn try_claim_idle(&self) -> Option<SweepRun> {
        let mut phase = self.phase();
        if *phase == Phase::Idle {
            *phase = Phase::Running;
            return Some(SweepRun {
                flight: self.clone(),
                finished: false,
            });
        }
        None
    }

    /// Waits until no background sweep holds this flight, then claims it exclusively for the
    /// caller so test-driven sweeps never race a background `schedule_agent_lifecycle_sweep`.
    #[cfg(test)]
    pub(super) async fn acquire(&self) -> SweepRun {
        loop {
            let notified = self.idle.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(run) = self.try_claim_idle() {
                return run;
            }
            notified.await;
        }
    }

    #[cfg(test)]
    pub(super) fn is_idle(&self) -> bool {
        *self.phase() == Phase::Idle
    }

    #[cfg(test)]
    pub(super) async fn wait_idle(&self) {
        loop {
            let notified = self.idle.notified();
            if *self.phase() == Phase::Idle {
                return;
            }
            notified.await;
        }
    }
}

/// The right to run sweeps, held until a sweep ends with nobody having asked again. Dropping it
/// early, even by a panic, lets the next ask run one.
pub(super) struct SweepRun {
    flight: SweepFlight,
    finished: bool,
}

impl SweepRun {
    /// Whether a sweep was asked for while the last one ran; if not, the right is given up.
    pub(super) fn asked_again(&mut self) -> bool {
        let mut phase = self.flight.phase();
        if *phase == Phase::RunningAskedAgain {
            *phase = Phase::Running;
            return true;
        }
        *phase = Phase::Idle;
        self.finished = true;
        drop(phase);
        #[cfg(test)]
        self.flight.idle.notify_waiters();
        false
    }

    /// Releases a test-acquired sweep run and reports whether a background sweep was requested
    /// while this test sweep held the flight.
    #[cfg(test)]
    pub(super) fn finish(mut self) -> bool {
        let mut phase = self.flight.phase();
        let asked_again = *phase == Phase::RunningAskedAgain;
        *phase = Phase::Idle;
        self.finished = true;
        drop(phase);
        self.flight.idle.notify_waiters();
        asked_again
    }
}

impl Drop for SweepRun {
    fn drop(&mut self) {
        if !self.finished {
            let mut phase = self.flight.phase();
            *phase = Phase::Idle;
            drop(phase);
            #[cfg(test)]
            self.flight.idle.notify_waiters();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_burst_of_sweep_requests_runs_the_sweep_at_most_twice() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let app = DaemonApp::bootstrap(config).unwrap();
        let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        )
        .runtime_state();
        // The test runtime runs spawned sweeps only once this task awaits, so all asks arrive first.
        for _ in 0..20 {
            runtime.schedule_agent_lifecycle_sweep();
        }
        let mut seen = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let runs = runtime.lifecycle_sweeps.runs();
            if runs == seen && runs > 0 && runtime.lifecycle_sweeps.is_idle() {
                break;
            }
            seen = runs;
        }
        let runs = runtime.lifecycle_sweeps.runs();
        assert!(
            (1..=2).contains(&runs),
            "20 requests made {runs} sweeps; one running sweep must absorb them"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sweep_agent_lifecycle_for_test_waits_for_in_flight_scheduled_sweep() {
        crate::test_support::isolated_env_test!();
        let temp = crate::test_support::TestTempDir::new("sweep-flight-acquire");
        let worktree = crate::test_support::TestWorktree::new("sweep-flight-acquire");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (room, _parent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        )
        .runtime_state();
        let store = &runtime.owned.durable_state_store;
        store
            .agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                    owner: room.owner_user_id().into(),
                    room: room.id().into(),
                    agent: "bystander".into(),
                    prompt: "bystander-turn".into(),
                    run: None,
                    id: "bystander-spawn".into(),
                    kind: "delegate".into(),
                    resource: Some("gone-child".into()),
                    now: crate::session::unix_epoch_ms(),
                },
            )
            .unwrap();
        let fault = temp.path().join("stall-bystander");
        std::fs::write(&fault, "bystander\n").unwrap();
        runtime
            .owned
            .agent_wakes
            .set_task_stall_fault(fault.clone());

        runtime.schedule_agent_lifecycle_sweep();
        let wait_claimed = std::time::Instant::now();
        while runtime.task_work.is_idle() && wait_claimed.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            !runtime.task_work.is_idle(),
            "background sweep should have claimed bystander"
        );

        let release = fault.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let _ = std::fs::remove_file(release);
        });

        runtime.sweep_agent_lifecycle_for_test().await.unwrap();
        let bystander = store
            .agent_tasks(Some(room.id()), Some("bystander"))
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(
            bystander.obligations[0].status, "cancelled",
            "test sweep must not return before in-flight scheduled sweep settles bystander: {bystander:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sweep_agent_lifecycle_for_test_preserves_concurrent_scheduled_sweep() {
        crate::test_support::isolated_env_test!();
        let temp = crate::test_support::TestTempDir::new("sweep-flight-reschedule");
        let worktree = crate::test_support::TestWorktree::new("sweep-flight-reschedule");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (room, _parent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        )
        .runtime_state();
        let store = &runtime.owned.durable_state_store;
        store
            .agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                    owner: room.owner_user_id().into(),
                    room: room.id().into(),
                    agent: "bystander".into(),
                    prompt: "bystander-turn".into(),
                    run: None,
                    id: "bystander-spawn".into(),
                    kind: "delegate".into(),
                    resource: Some("gone-child".into()),
                    now: crate::session::unix_epoch_ms(),
                },
            )
            .unwrap();
        let fault = temp.path().join("stall-test-sweep");
        std::fs::write(&fault, "bystander\n").unwrap();
        runtime
            .owned
            .agent_wakes
            .set_task_stall_fault(fault.clone());

        let sweep_rt = runtime.clone();
        let test_sweep =
            tokio::spawn(async move { sweep_rt.sweep_agent_lifecycle_for_test().await });
        let wait_claimed = std::time::Instant::now();
        while runtime.task_work.is_idle() && wait_claimed.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            !runtime.task_work.is_idle(),
            "test sweep should have claimed bystander"
        );
        let runs_during_test_sweep = runtime.lifecycle_sweeps.runs();
        runtime.schedule_agent_lifecycle_sweep();
        let _ = std::fs::remove_file(&fault);

        test_sweep.await.unwrap().unwrap();
        let wait_followup = std::time::Instant::now();
        while (runtime.lifecycle_sweeps.runs() <= runs_during_test_sweep
            || !runtime.lifecycle_sweeps.is_idle())
            && wait_followup.elapsed() < Duration::from_secs(5)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            runtime.lifecycle_sweeps.runs() > runs_during_test_sweep,
            "concurrent schedule_agent_lifecycle_sweep must run after test sweep releases the flight"
        );
    }
}
