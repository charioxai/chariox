//! Orders the start of each provider process, together with the record the
//! stop's deadline exit ends it by (`runtime::provider_exit_groups`), against the
//! kernel's stop: a provider process either started and was recorded before the
//! stop closed the gate, or it never starts.
use std::sync::{Arc, Mutex, MutexGuard};

use crate::error::DaemonError;

#[derive(Clone, Default)]
pub(crate) struct ProviderSpawnGate {
    closed: Arc<Mutex<bool>>,
    #[cfg(test)]
    pause: Arc<Mutex<Option<TestPause>>>,
}

#[cfg(test)]
type TestPause = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

impl ProviderSpawnGate {
    fn lock(&self) -> MutexGuard<'_, bool> {
        self.closed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns once a start in progress has recorded its process.
    pub(crate) fn close(&self) {
        *self.lock() = true;
    }

    pub(crate) fn refuse_if_closed(&self) -> Result<(), DaemonError> {
        if *self.lock() {
            return Err(kernel_stopping());
        }
        Ok(())
    }

    /// `start` spawns the process and records it; a provider handshake stays outside.
    pub(crate) fn start<T>(
        &self,
        start: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        #[cfg(test)]
        self.wait_if_paused();
        let closed = self.lock();
        if *closed {
            return Err(kernel_stopping());
        }
        start()
    }

    /// The next start stops after its caller's own admission checks, says so,
    /// and goes on when released.
    #[cfg(test)]
    pub(crate) fn pause_next_start_for_test(
        &self,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *self.pause.lock().unwrap() = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    #[cfg(test)]
    fn wait_if_paused(&self) {
        let pause = self.pause.lock().unwrap().take();
        if let Some((entered, release)) = pause {
            entered.send(()).unwrap();
            release.recv().unwrap();
        }
    }
}

fn kernel_stopping() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "provider_launch",
        message: "the kernel is stopping, so it starts no provider; retry after it starts again"
            .into(),
    }
}
