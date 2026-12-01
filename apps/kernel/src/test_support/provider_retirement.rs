//! Provider process removal makes one attempt and keeps a process whose tree has not stopped yet
//! for a retry: kernel maintenance, or the runtime's bounded retry. How long the tree takes to stop
//! depends on host load, so a test that needs the process gone drives that retry, as the kernel
//! does, instead of assuming one attempt finished it.
use crate::{DaemonApp, DaemonError};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(10);

/// Kernel maintenance until no provider process is left retiring, or the bound passes; the test's
/// own assertion then decides.
pub(crate) fn finish_provider_retirements(app: &mut DaemonApp) {
    let deadline = Instant::now() + PATIENCE;
    while app.provider_retirements_pending() && Instant::now() < deadline {
        app.finish_pending_provider_retirements();
        if app.provider_retirements_pending() {
            std::thread::sleep(POLL);
        }
    }
}

/// `finish_provider_retirements` for an app behind the runtime's lock, released between passes.
pub(crate) async fn finish_provider_retirements_shared(app: &tokio::sync::Mutex<DaemonApp>) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        {
            let mut app = app.lock().await;
            app.finish_pending_provider_retirements();
            if !app.provider_retirements_pending() || Instant::now() >= deadline {
                return;
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Runs `step` again while it fails only because a provider process is still retiring (a removal
/// kept for retry, or a launch onto a retiring target), with kernel maintenance in between,
/// bounded. For steps that change nothing when they fail that way.
pub(crate) fn retry_while_retiring<R>(
    app: &mut DaemonApp,
    mut step: impl FnMut(&mut DaemonApp) -> Result<R, DaemonError>,
) -> Result<R, DaemonError> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match step(app) {
            Err(error)
                if crate::pty::cleanup_retained_for_retry(&error) && Instant::now() < deadline =>
            {
                app.finish_pending_provider_retirements();
                std::thread::sleep(POLL);
            }
            result => return result,
        }
    }
}
