//! A launch held before start can run on another owned kernel instead.
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use super::{ExecOutput, LaunchIntent};
use crate::error::DaemonError;

pub(crate) type PlacementFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, DaemonError>> + Send + 'a>>;

/// The binary exec operations of one other kernel, reached with the holding
/// agent's own gateway grant. Implementations forward the existing exec
/// operations; they add no authority of their own.
pub(crate) trait ExecPlacement: Send + Sync {
    /// Starts the launch there exactly once and returns the target's exec id.
    /// `attributed_agent` names the holding agent as the target must show it.
    fn open<'a>(
        &'a self,
        intent: &'a LaunchIntent,
        attributed_agent: Option<String>,
        deadline_unix_ms: Option<u64>,
    ) -> PlacementFuture<'a, String>;
    fn write<'a>(
        &'a self,
        exec_id: &'a str,
        offset: u64,
        data_base64: &'a str,
    ) -> PlacementFuture<'a, u64>;
    fn close_stdin<'a>(&'a self, exec_id: &'a str, offset: u64) -> PlacementFuture<'a, u64>;
    fn read<'a>(
        &'a self,
        exec_id: &'a str,
        after_cursor: u64,
        wait: Duration,
    ) -> PlacementFuture<'a, ExecOutput>;
    fn cancel<'a>(&'a self, exec_id: &'a str) -> PlacementFuture<'a, ()>;
    /// The launch's state there, as that kernel lists it; `None` once it lists it no more.
    fn state<'a>(&'a self, exec_id: &'a str) -> PlacementFuture<'a, Option<super::ExecState>>;
}

/// One decision to run a held launch elsewhere, taken while it was queued.
pub(super) struct Placed {
    pub(super) target: Arc<dyn ExecPlacement>,
    pub(super) attributed_agent: Option<String>,
    /// The launch's exec id there, once that kernel took it.
    pub(super) remote_id: std::sync::OnceLock<String>,
    /// That kernel said the launch runs (or ran): it is held there no more.
    pub(super) started_there: std::sync::atomic::AtomicBool,
    /// When a list last asked that kernel how it holds the launch.
    pub(super) asked_at: std::sync::Mutex<Option<std::time::Instant>>,
    /// A list is asking that kernel now: no other list asks until it has its answer.
    pub(super) asking: std::sync::atomic::AtomicBool,
    /// That kernel's latest answer; `None` before one, or once it lists the launch no more.
    pub(super) there: std::sync::Mutex<Option<super::ExecState>>,
}

impl Placed {
    pub(super) fn asked_at(&self) -> Option<std::time::Instant> {
        *self.asked_at.lock().expect("placed launch poisoned")
    }

    /// Starts this list's ask, unless another list is asking; the ask ends when the guard drops.
    pub(super) fn begin_ask(&self) -> Option<Asking<'_>> {
        self.asking
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .ok()?;
        *self.asked_at.lock().expect("placed launch poisoned") = Some(std::time::Instant::now());
        Some(Asking(self))
    }

    pub(super) fn seen_there(&self, state: Option<super::ExecState>) {
        if self
            .started_there
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        if matches!(
            state,
            Some(super::ExecState::Running | super::ExecState::Finished)
        ) {
            self.started_there
                .store(true, std::sync::atomic::Ordering::Release);
        }
        *self.there.lock().expect("placed launch poisoned") = state;
    }

    pub(super) fn last_seen_there(&self) -> Option<super::ExecState> {
        self.there.lock().expect("placed launch poisoned").clone()
    }
}

/// One list's ask of a placed launch's kernel, in progress.
pub(super) struct Asking<'a>(&'a Placed);

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.0
            .asking
            .store(false, std::sync::atomic::Ordering::Release);
    }
}
