//! MP-08 / MP-09 / MP-10 / MP-11: one lifecycle sweep runs at a time. A sweep reads the whole task
//! ledger, and every settled turn, prompt dispatch and Room change asks for one, so asking while a sweep
//! runs only marks that it must run once more instead of starting another. Peer outcome delivery
//! passes run one at a time the same way, apart from the sweep.
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Running,
    RunningAskedAgain,
}

#[derive(Clone, Default)]
pub struct SweepFlight {
    pub phase: Arc<Mutex<Phase>>,
    #[cfg(any(test, feature = "test-support"))]
    pub idle: Arc<tokio::sync::Notify>,
    #[cfg(any(test, feature = "test-support"))]
    pub runs: Arc<std::sync::atomic::AtomicUsize>,
}

impl SweepFlight {
    pub fn phase(&self) -> std::sync::MutexGuard<'_, Phase> {
        self.phase.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the caller must run the sweep; otherwise the running one runs again.
    pub fn ask(&self) -> Option<SweepRun> {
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn record_run(&self) {
        self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn runs(&self) -> usize {
        self.runs.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn try_claim_idle(&self) -> Option<SweepRun> {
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
    #[cfg(any(test, feature = "test-support"))]
    pub async fn acquire(&self) -> SweepRun {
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_idle(&self) -> bool {
        *self.phase() == Phase::Idle
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn wait_idle(&self) {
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
pub struct SweepRun {
    pub flight: SweepFlight,
    pub finished: bool,
}

impl SweepRun {
    /// Whether a sweep was asked for while the last one ran; if not, the right is given up.
    pub fn asked_again(&mut self) -> bool {
        let mut phase = self.flight.phase();
        if *phase == Phase::RunningAskedAgain {
            *phase = Phase::Running;
            return true;
        }
        *phase = Phase::Idle;
        self.finished = true;
        drop(phase);
        #[cfg(any(test, feature = "test-support"))]
        self.flight.idle.notify_waiters();
        false
    }

    /// Releases a test-acquired sweep run and reports whether a background sweep was requested
    /// while this test sweep held the flight.
    #[cfg(any(test, feature = "test-support"))]
    pub fn finish(mut self) -> bool {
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
            #[cfg(any(test, feature = "test-support"))]
            self.flight.idle.notify_waiters();
        }
    }
}
