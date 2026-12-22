//! A secret step (a Vault fill, a capture, a change of what is masked) has the user's browser to itself: it holds the
//! write side of the browser's protection barrier, every other browser operation holds the read side.
use super::kernel_browser_runtime::host_error;
use super::KernelRuntimeState;
use crate::error::DaemonError;
use std::time::Duration;
use tokio::sync::OwnedRwLockWriteGuard;

/// How long an answered viewer request may take to let go before the waits are ended again. A request the kernel had
/// admitted but not yet sent when the first round ran is caught by the next one.
const ROUND: Duration = Duration::from_millis(250);

impl KernelRuntimeState {
    /// A viewer of a quiet page holds the read side for up to 10 s while it waits for a change. Those waits are ended,
    /// so the step starts at once; the viewer's next request queues behind it.
    pub(super) async fn kernel_browser_exclusive(
        &self,
        scope: &str,
    ) -> Result<OwnedRwLockWriteGuard<()>, DaemonError> {
        let barrier = self
            .owned
            .kernel_browser_secret_observations
            .barrier(scope)?;
        let mut guard = std::pin::pin!(barrier.write_owned());
        // The first poll takes a free barrier or queues for it: from then on no new operation starts.
        if let Ok(guard) = tokio::time::timeout(Duration::ZERO, &mut guard).await {
            return Ok(guard);
        }
        loop {
            let (host, key) = (self.owned.kernel_browser_host.clone(), scope.to_owned());
            let round = async {
                let ended = tokio::task::spawn_blocking(move || host.end_viewer_waits(&key))
                    .await
                    .map_err(|_| {
                        host_error("MD-5: ending the viewer waits was interrupted".into())
                    });
                tokio::time::sleep(ROUND).await;
                ended
            };
            tokio::select! {
                biased;
                guard = &mut guard => return Ok(guard),
                // A controller that cannot answer ends its waits by failing them, so only an interrupted task is an error.
                ended = round => { let _ = ended?; }
            }
        }
    }
}
