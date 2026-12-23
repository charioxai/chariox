//! Skill receipts a leased worker owes the home. The worker finds them while it reads its
//! provider's output under the app lock; the home needs its own app lock to record them and may
//! be waiting for this worker at that moment, so they leave here without any lock (row 1758).
use super::*;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex as StdMutex;

type Delivery = Pin<Box<dyn Future<Output = ()> + Send>>;

#[derive(Default)]
pub(super) struct SkillReceiptOutbox {
    /// Present while the leased agent has a receipt on its way, with those behind it.
    waiting: StdMutex<HashMap<String, VecDeque<Delivery>>>,
    settled: tokio::sync::Notify,
}

impl SkillReceiptOutbox {
    /// Receipts of one leased agent reach the home in the order the provider gave them.
    pub(super) fn send(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        leased_agent_id: &str,
        delivery: impl Future<Output = ()> + Send + 'static,
    ) {
        let mut waiting = self.waiting();
        if let Some(behind) = waiting.get_mut(leased_agent_id) {
            behind.push_back(Box::pin(delivery));
            return;
        }
        waiting.insert(leased_agent_id.to_string(), VecDeque::new());
        drop(waiting);
        let outbox = Arc::clone(self);
        let leased_agent_id = leased_agent_id.to_string();
        let mut next: Delivery = Box::pin(delivery);
        runtime.spawn(async move {
            loop {
                next.await;
                let mut waiting = outbox.waiting();
                let Some(following) = waiting
                    .get_mut(&leased_agent_id)
                    .and_then(VecDeque::pop_front)
                else {
                    waiting.remove(&leased_agent_id);
                    break;
                };
                next = following;
            }
            outbox.settled.notify_waiters();
        });
    }

    /// Returns once the home has answered every receipt of the leased agent. Output that ends a
    /// turn waits for it: the home records a receipt only while its turn is still running.
    pub(super) async fn settled(&self, leased_agent_id: &str) {
        loop {
            let settled = self.settled.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            if !self.waiting().contains_key(leased_agent_id) {
                return;
            }
            settled.await;
        }
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<String, VecDeque<Delivery>>> {
        self.waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
