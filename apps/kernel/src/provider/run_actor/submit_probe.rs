//! Test seam: the prompts a provider run received. Every kernel numbers its runs from
//! `provider-run-1`, so the table belongs to one kernel's registry, never to the process.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// A reply a test holds back stays held at most this long if the test never lets it go.
const HELD_REPLY_LIMIT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct HeldReply {
    released: Mutex<bool>,
    changed: Condvar,
}

impl HeldReply {
    pub(super) fn wait_until_released(&self) {
        let released = self
            .released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = self
            .changed
            .wait_timeout_while(released, HELD_REPLY_LIMIT, |released| !*released);
    }

    fn release(&self) {
        *self
            .released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.changed.notify_all();
    }
}

struct RunProbeEntry {
    prompt_ids: Vec<String>,
    notify: Arc<Notify>,
    held_reply: Option<Arc<HeldReply>>,
}

#[derive(Clone, Default)]
pub(super) struct SubmitProbes {
    entries: Arc<Mutex<BTreeMap<String, RunProbeEntry>>>,
}

impl SubmitProbes {
    fn entries(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, RunProbeEntry>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn record(&self, run_id: &str, prompt_id: &str) {
        let notify = self.entries().get_mut(run_id).map(|entry| {
            entry.prompt_ids.push(prompt_id.to_string());
            Arc::clone(&entry.notify)
        });
        if let Some(notify) = notify {
            notify.notify_waiters();
        }
    }

    /// The reply a test holds back for this run, if it holds one.
    pub(super) fn held_reply(&self, run_id: &str) -> Option<Arc<HeldReply>> {
        self.entries()
            .get(run_id)
            .and_then(|entry| entry.held_reply.clone())
    }

    pub(super) fn for_run(&self, run_id: impl Into<String>) -> ProviderSubmitProbe {
        let run_id = run_id.into();
        let notify = Arc::new(Notify::new());
        self.entries().insert(
            run_id.clone(),
            RunProbeEntry {
                prompt_ids: Vec::new(),
                notify: Arc::clone(&notify),
                held_reply: None,
            },
        );
        ProviderSubmitProbe {
            probes: self.clone(),
            run_id,
            notify,
        }
    }
}

/// Tracks prompt IDs submitted to one provider run of one kernel during a test and
/// removes the tracking entry on drop.
pub(crate) struct ProviderSubmitProbe {
    probes: SubmitProbes,
    run_id: String,
    notify: Arc<Notify>,
}

impl ProviderSubmitProbe {
    /// The provider takes the prompt but its reply stays unsent until `release_reply` or drop,
    /// so a test cuts at the in-flight point without racing a timer.
    pub(crate) fn hold_reply(self) -> Self {
        if let Some(entry) = self.probes.entries().get_mut(&self.run_id) {
            entry.held_reply = Some(Arc::default());
        }
        self
    }

    /// The provider answers the held prompt now: the run's worker finishes that submit and
    /// takes the next one while the probe keeps counting.
    pub(crate) fn release_reply(&self) {
        if let Some(held) = self.probes.held_reply(&self.run_id) {
            held.release();
        }
    }

    pub(crate) fn submitted_prompt_ids(&self) -> Vec<String> {
        self.probes
            .entries()
            .get(&self.run_id)
            .map(|entry| entry.prompt_ids.clone())
            .unwrap_or_default()
    }

    pub(crate) async fn wait_for_submit_count(&self, expected: usize, timeout: Duration) {
        tokio::time::timeout(timeout, async {
            loop {
                let notified = self.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.submitted_prompt_ids().len() >= expected {
                    return;
                }
                notified.await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "timed out waiting for {expected} provider submit(s) on run {} (observed {:?})",
                self.run_id,
                self.submitted_prompt_ids()
            )
        });
    }
}

impl Drop for ProviderSubmitProbe {
    fn drop(&mut self) {
        if let Some(entry) = self.probes.entries().remove(&self.run_id) {
            if let Some(held) = entry.held_reply {
                held.release();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SubmitProbes;

    /// A released reply frees the worker at once, long before the hold's safety limit.
    #[test]
    fn a_released_reply_frees_the_waiting_worker_while_the_probe_lives() {
        let probes = SubmitProbes::default();
        let probe = probes.for_run("provider-run-1").hold_reply();
        let held = probes
            .held_reply("provider-run-1")
            .expect("the reply is held");
        let worker = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            held.wait_until_released();
            started.elapsed()
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        probe.release_reply();
        let waited = worker.join().unwrap();
        assert!(
            waited < std::time::Duration::from_secs(5),
            "the worker stayed held for {waited:?} after release_reply"
        );
        probes.record("provider-run-1", "prompt-after-release");
        assert_eq!(probe.submitted_prompt_ids(), ["prompt-after-release"]);
    }

    /// Two kernels in one test process both name their first run `provider-run-1`.
    #[test]
    fn probes_of_two_kernels_with_the_same_run_id_stay_apart() {
        let (first, second) = (SubmitProbes::default(), SubmitProbes::default());
        let first_probe = first.for_run("provider-run-1");
        let second_probe = second.for_run("provider-run-1");
        first.record("provider-run-1", "prompt-a");
        assert_eq!(first_probe.submitted_prompt_ids(), ["prompt-a"]);
        assert!(second_probe.submitted_prompt_ids().is_empty());
        drop(first_probe);
        second.record("provider-run-1", "prompt-b");
        assert_eq!(second_probe.submitted_prompt_ids(), ["prompt-b"]);
    }
}
