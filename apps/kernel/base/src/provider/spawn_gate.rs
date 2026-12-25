//! Orders the start of each provider process of a store against the stop's
//! cleanup: a provider process either started, and the cleanup ends it with its
//! run, or it never starts. The stop's deadline exit waits for no launch: it
//! ends every run at once (`runtime::containment`).
use std::sync::{Arc, Mutex, MutexGuard};

use crate::error::DaemonError;

#[derive(Clone, Default)]
pub struct ProviderSpawnGate {
    closed: Arc<Mutex<bool>>,
    #[cfg(any(test, feature = "test-support"))]
    pause: Arc<Mutex<Option<TestPause>>>,
}

#[cfg(any(test, feature = "test-support"))]
type TestPause = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

fn kernel_stopping() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "provider_launch",
        message: crate::process_spawn::kernel_stopping().to_string(),
    }
}

impl ProviderSpawnGate {
    fn lock(&self) -> MutexGuard<'_, bool> {
        self.closed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns once a start in progress has started its process.
    pub fn close(&self) {
        *self.lock() = true;
    }

    pub fn is_closed(&self) -> bool {
        *self.lock()
    }

    pub fn refuse_if_closed(&self) -> Result<(), DaemonError> {
        if *self.lock() {
            return Err(kernel_stopping());
        }
        Ok(())
    }

    /// `start` spawns the process and records it; a provider handshake stays outside.
    pub fn start<T>(
        &self,
        start: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        self.wait_if_paused();
        let closed = self.lock();
        if *closed {
            return Err(kernel_stopping());
        }
        start()
    }

    /// The next start stops after its caller's own admission checks, says so,
    /// and goes on when released.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_next_start_for_test(
        &self,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *self.pause.lock().unwrap() = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn wait_if_paused(&self) {
        let pause = self.pause.lock().unwrap().take();
        if let Some((entered, release)) = pause {
            entered.send(()).unwrap();
            release.recv().unwrap();
        }
    }
}
