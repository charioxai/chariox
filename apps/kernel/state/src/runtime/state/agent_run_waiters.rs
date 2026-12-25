//! A blocked `chariox.agents.run` call is the consumer of its workers' completions.
//!
//! One consumer per completion, decided by an atomic take: the call that still waits on a
//! worker gets its end, and anyone else is told through `child_finished`. The map is in memory
//! on purpose: a restart ends the call with its turn, and an end the call had not returned is
//! still pending in its publication claim, which the restart tells through the event path.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

use crate::durable_state::agent_lifecycle::AgentTaskExecution;
use crate::provider::TurnOutcome;
use crate::runtime::projection::AwaitedWorker;

pub struct WorkerEnd {
    pub task: AgentTaskExecution,
    pub outcome: TurnOutcome,
    pub deadline_reached: bool,
    pub public_answer: Option<serde_json::Value>,
    /// The hold on telling the parent of a claimed publication, kept by the call until its
    /// receipt marks the claim told or the end goes back to the event path.
    pub telling: Option<Arc<super::task_work_flight::TaskWorkClaim>>,
}

/// A call's wait for one worker: what its caller waits on while the call blocks.
struct Waiter {
    wait: AwaitedWorker,
    sender: oneshot::Sender<WorkerEnd>,
}

#[derive(Default, Clone)]
pub struct AgentRunWaiters(
    Arc<Mutex<BTreeMap<String, Waiter>>>,
    #[cfg(any(test, feature = "test-support"))] pause_test::ClaimPause,
);

impl AgentRunWaiters {
    fn map(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Waiter>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The call of `caller` waits for the end of the task of its worker `name`.
    pub fn register(&self, caller: &str, worker: &str, name: &str) -> oneshot::Receiver<WorkerEnd> {
        let (sender, receiver) = oneshot::channel();
        let wait = AwaitedWorker {
            caller: caller.to_string(),
            worker: worker.to_string(),
            name: name.to_string(),
            since_ms: crate::session::unix_epoch_ms(),
        };
        self.map()
            .insert(worker.to_string(), Waiter { wait, sender });
        receiver
    }

    /// Every worker a call still waits for.
    pub fn awaited(&self) -> Vec<AwaitedWorker> {
        self.map()
            .values()
            .map(|waiter| waiter.wait.clone())
            .collect()
    }

    /// The call stops waiting: a later end of the worker goes to the event path. Returns the end
    /// already sent to it. The channel is closed before it is drained, so a claim that took the
    /// sender earlier either sent before the close (returned here) or fails and takes the event
    /// path; the end is never sent into a receiver nobody reads.
    pub fn abandon(
        &self,
        worker: &str,
        end: &mut oneshot::Receiver<WorkerEnd>,
    ) -> Option<WorkerEnd> {
        self.map().remove(worker);
        end.close();
        let sent = end.try_recv().ok();
        #[cfg(any(test, feature = "test-support"))]
        self.1.let_claim_send();
        sent
    }

    /// Hands the end to the call waiting on the worker; false when nobody waits any more.
    pub async fn claim(&self, worker: &str, end: WorkerEnd) -> bool {
        let waiter = self.map().remove(worker);
        #[cfg(any(test, feature = "test-support"))]
        let held = self.1.hold_claim().await;
        let sent = waiter.is_some_and(|waiter| waiter.sender.send(end).is_ok());
        #[cfg(any(test, feature = "test-support"))]
        if let Some(sent_signal) = held {
            let _ = sent_signal.send(());
        }
        sent
    }
}

#[cfg(any(test, feature = "test-support"))]
impl AgentRunWaiters {
    /// The next claim stops after it took its sender and resumes when the call abandons the
    /// worker, right after it drained its channel; `reached` fires at the stop.
    pub fn pause_next_claim(&self) -> oneshot::Receiver<()> {
        self.1.arm()
    }

    pub fn discard_paused_claim(&self) {
        self.1.discard();
    }

    /// The kernel stops with its calls: an end a dropped call held goes nowhere.
    pub fn stop_with_calls(&self) {
        self.1
            .stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn stopped_with_calls(&self) -> bool {
        self.1.stopped.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(any(test, feature = "test-support"))]
mod pause_test {
    use std::sync::{mpsc, Arc, Mutex};
    use tokio::sync::oneshot;

    struct Held {
        reached: oneshot::Sender<()>,
        resume: oneshot::Receiver<()>,
        sent: mpsc::Sender<()>,
    }

    struct Releasing {
        resume: oneshot::Sender<()>,
        sent: mpsc::Receiver<()>,
    }

    #[derive(Default, Clone)]
    pub struct ClaimPause {
        held: Arc<Mutex<Option<Held>>>,
        releasing: Arc<Mutex<Option<Releasing>>>,
        pub stopped: Arc<std::sync::atomic::AtomicBool>,
    }

    impl ClaimPause {
        pub fn arm(&self) -> oneshot::Receiver<()> {
            let (reached, reached_rx) = oneshot::channel();
            let (resume_tx, resume) = oneshot::channel();
            let (sent_tx, sent_rx) = mpsc::channel();
            *self.held.lock().unwrap() = Some(Held {
                reached,
                resume,
                sent: sent_tx,
            });
            *self.releasing.lock().unwrap() = Some(Releasing {
                resume: resume_tx,
                sent: sent_rx,
            });
            reached_rx
        }

        /// Stops an armed claim until the abandoning call lets it go; returns what tells that
        /// call the claim has sent.
        pub async fn hold_claim(&self) -> Option<mpsc::Sender<()>> {
            let held = self.held.lock().unwrap().take()?;
            let _ = held.reached.send(());
            let _ = held.resume.await;
            Some(held.sent)
        }

        pub fn discard(&self) {
            self.releasing.lock().unwrap().take();
        }

        /// Called by the abandoning call: lets the held claim send and waits until it has.
        pub fn let_claim_send(&self) {
            let releasing = self.releasing.lock().unwrap().take();
            if let Some(releasing) = releasing {
                let _ = releasing.resume.send(());
                releasing
                    .sent
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .expect("the held claim sent");
            }
        }
    }
}
