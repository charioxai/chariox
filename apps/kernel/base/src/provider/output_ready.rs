//! MP-08 / MP-10: readiness hints wake the shared pump without moving provider
//! I/O or prompt settlement out of the provider actor.
use crate::boundary_stores::{ProviderOutputDeadlineStore, RuntimeChangeSignal};
use std::collections::BTreeSet;
use std::sync::{mpsc, Arc, Mutex};

#[derive(Debug, Clone, Default)]
pub struct ProviderOutputReadySignal {
    changes: Arc<RuntimeChangeSignal>,
    ready: Arc<Mutex<BTreeSet<String>>>,
    deadlines: ProviderOutputDeadlineStore,
}
impl ProviderOutputReadySignal {
    pub fn sequence(&self) -> u64 {
        self.changes.sequence()
    }
    pub async fn wait_for_change_after(&self, sequence: u64) {
        self.changes.wait_for_change_after(sequence).await;
    }
    pub fn take_ready_provider_run_ids(&self) -> BTreeSet<String> {
        let mut ready = std::mem::take(
            &mut *self
                .ready
                .lock()
                .expect("provider output readiness poisoned"),
        );
        ready.extend(
            self.deadlines
                .take_due_provider_run_ids(crate::session::unix_epoch_ms()),
        );
        ready
    }
    pub fn next_due_at_ms(&self) -> Option<u64> {
        self.deadlines.next_due_at_ms()
    }
    pub fn record_after(&self, run_id: &str, delay_ms: u64) {
        self.deadlines.schedule(
            run_id,
            crate::session::unix_epoch_ms().saturating_add(delay_ms),
        );
        self.changes.record_change();
    }
    pub fn record(&self, run_id: &str) {
        if self
            .ready
            .lock()
            .expect("provider output readiness poisoned")
            .insert(run_id.to_string())
        {
            self.changes.record_change();
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProviderEventNotifier {
    binding: Arc<Mutex<Option<(String, ProviderOutputReadySignal)>>>,
}
impl ProviderEventNotifier {
    pub fn bind(&self, run_id: String, signal: ProviderOutputReadySignal) {
        *self
            .binding
            .lock()
            .expect("provider event notifier poisoned") = Some((run_id, signal));
        // Include anything queued before the runtime was installed.
        self.notify();
    }
    pub fn inherit_binding(&self, other: &Self) {
        *self
            .binding
            .lock()
            .expect("provider event notifier poisoned") = other
            .binding
            .lock()
            .expect("provider event notifier poisoned")
            .clone();
        self.notify();
    }
    pub fn notify(&self) {
        if let Some((run_id, signal)) = self
            .binding
            .lock()
            .expect("provider event notifier poisoned")
            .as_ref()
        {
            signal.record(run_id);
        }
    }
    pub fn send<T>(&self, tx: &mpsc::Sender<T>, value: T) -> Result<(), mpsc::SendError<T>> {
        tx.send(value)?;
        self.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn queued_provider_events_wake_the_pump_and_coalesce_run_ids() {
        let signal = ProviderOutputReadySignal::default();
        let notifier = ProviderEventNotifier::default();
        notifier.bind("run-1".into(), signal.clone());
        signal.take_ready_provider_run_ids();
        let sequence = signal.sequence();
        let (tx, rx) = mpsc::channel();
        notifier.send(&tx, "first").unwrap();
        notifier.send(&tx, "second").unwrap();
        tokio::time::timeout(
            std::time::Duration::from_millis(50),
            signal.wait_for_change_after(sequence),
        )
        .await
        .unwrap();
        assert_eq!(
            signal.take_ready_provider_run_ids(),
            BTreeSet::from(["run-1".into()])
        );
        assert_eq!(rx.try_recv().unwrap(), "first");
        assert_eq!(rx.try_recv().unwrap(), "second");
        assert!(signal.take_ready_provider_run_ids().is_empty());
    }
    #[tokio::test]
    async fn a_quiet_provider_phase_becomes_ready_at_its_deadline() {
        let signal = ProviderOutputReadySignal::default();
        let sequence = signal.sequence();
        signal.record_after("quiet-run", 25);
        signal.wait_for_change_after(sequence).await;
        assert!(signal.take_ready_provider_run_ids().is_empty());
        let due = signal.next_due_at_ms().unwrap();
        let delay = due.saturating_sub(crate::session::unix_epoch_ms());
        tokio::time::sleep(std::time::Duration::from_millis(delay + 1)).await;
        assert_eq!(
            signal.take_ready_provider_run_ids(),
            BTreeSet::from(["quiet-run".into()])
        );
        assert_eq!(signal.next_due_at_ms(), None);
    }

    #[test]
    fn reconnect_inherits_the_binding_without_changing_the_reader_notifier() {
        let signal = ProviderOutputReadySignal::default();
        let old = ProviderEventNotifier::default();
        old.bind("run".into(), signal.clone());
        let next = ProviderEventNotifier::default();
        let reader = next.clone();
        next.inherit_binding(&old);
        signal.take_ready_provider_run_ids();
        reader.notify();
        assert_eq!(
            signal.take_ready_provider_run_ids(),
            BTreeSet::from(["run".into()])
        );
    }
}
