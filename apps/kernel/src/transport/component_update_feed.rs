//! Local 1037 / relay peer 463 (row 989): the provider CLI install rows one subscription follows.
//! Only the kernel owner's subscriptions get them, local or relayed, in Room and Room list
//! scope alike; a client lists the rows once and then follows their changes.
use tokio::sync::watch;

use crate::local::ComponentUpdateEntry;
use crate::runtime::router::CommandRouter;
use crate::transport::kernel_protocol::KernelEvent;

pub(crate) struct ComponentUpdateFeed {
    /// `None` when the subscriber is not the kernel owner: no rows.
    rows: Option<watch::Receiver<Vec<ComponentUpdateEntry>>>,
    /// `changed` saw a change, which marks it seen in the receiver: the next event still sends it.
    changed: bool,
}

impl ComponentUpdateFeed {
    pub(crate) fn new(router: &CommandRouter, owner: bool) -> Self {
        Self {
            rows: owner.then(|| router.follow_component_updates()),
            changed: false,
        }
    }

    /// The rows to send now: once after each change since the subscription started.
    pub(crate) fn next_event(&mut self) -> Option<KernelEvent> {
        let rows = self.rows.as_mut()?;
        if !(std::mem::take(&mut self.changed) || rows.has_changed().unwrap_or(false)) {
            return None;
        }
        Some(KernelEvent::ComponentUpdatesChanged {
            entries: rows.borrow_and_update().clone(),
        })
    }

    /// Resolves once the rows changed; never for a subscription that gets none.
    pub(crate) async fn changed(&mut self) {
        let Some(rows) = self.rows.as_mut() else {
            return std::future::pending().await;
        };
        if rows.changed().await.is_err() {
            return std::future::pending().await;
        }
        self.changed = true;
    }
}
