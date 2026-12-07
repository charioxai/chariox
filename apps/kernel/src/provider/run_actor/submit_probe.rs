//! Test seam: the prompts a provider run received. Every kernel numbers its runs from
//! `provider-run-1`, so the table belongs to one kernel's registry, never to the process.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

struct RunProbeEntry {
    prompt_ids: Vec<String>,
    notify: Arc<Notify>,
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

    pub(super) fn for_run(&self, run_id: impl Into<String>) -> ProviderSubmitProbe {
        let run_id = run_id.into();
        let notify = Arc::new(Notify::new());
        self.entries().insert(
            run_id.clone(),
            RunProbeEntry {
                prompt_ids: Vec::new(),
                notify: Arc::clone(&notify),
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
        self.probes.entries().remove(&self.run_id);
    }
}

#[cfg(test)]
mod tests {
    use super::SubmitProbes;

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
