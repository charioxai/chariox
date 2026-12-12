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
    /// Held while a list asks that kernel: one ask at a time, and a list that waited for another's
    /// ask can use its answer.
    pub(super) asking: tokio::sync::Mutex<()>,
    /// That kernel's latest answer; `None` before one, or once it lists the launch no more.
    pub(super) there: std::sync::Mutex<Option<super::ExecState>>,
    /// When that answer came.
    pub(super) answered_at: std::sync::Mutex<Option<std::time::Instant>>,
}

impl Placed {
    pub(super) fn is_asking(&self) -> bool {
        self.asking.try_lock().is_err()
    }

    pub(super) fn asked_at(&self) -> Option<std::time::Instant> {
        *self.asked_at.lock().expect("placed launch poisoned")
    }

    fn answered_at(&self) -> Option<std::time::Instant> {
        *self.answered_at.lock().expect("placed launch poisoned")
    }

    /// Asks that kernel how it holds the launch, for a list that began at `listed_at`, one list at
    /// a time. When another list is already probing this target, waits at most until
    /// `occupied_deadline` to share its answer without blocking the caller for the full
    /// `PLACED_STATE_WAIT` behind unrelated silent peers.
    pub(super) async fn ask(
        &self,
        listed_at: std::time::Instant,
        deadline: tokio::time::Instant,
        occupied_deadline: tokio::time::Instant,
    ) {
        if tokio::time::Instant::now() >= deadline {
            return;
        }
        let (_asking, rpc_deadline) = match self.asking.try_lock() {
            Ok(guard) => (guard, deadline),
            Err(_) => {
                let wait_until = deadline.min(occupied_deadline);
                if tokio::time::Instant::now() >= wait_until {
                    return;
                }
                match tokio::time::timeout_at(wait_until, self.asking.lock()).await {
                    Ok(guard) => (guard, wait_until),
                    Err(_) => return,
                }
            }
        };
        let answered_at = self.answered_at();
        if self
            .started_there
            .load(std::sync::atomic::Ordering::Acquire)
            || answered_at.is_some_and(|at| at >= listed_at)
        {
            return;
        }
        if tokio::time::Instant::now() >= rpc_deadline {
            return;
        }
        *self.asked_at.lock().expect("placed launch poisoned") = Some(std::time::Instant::now());
        let Some(remote_id) = self.remote_id.get() else {
            return;
        };
        if let Ok(Ok(there)) =
            tokio::time::timeout_at(rpc_deadline, self.target.state(remote_id)).await
        {
            self.seen_there(there);
        }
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
        *self.answered_at.lock().expect("placed launch poisoned") = Some(std::time::Instant::now());
    }

    pub(super) fn last_seen_there(&self) -> Option<super::ExecState> {
        self.there.lock().expect("placed launch poisoned").clone()
    }
}
