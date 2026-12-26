// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel-owned state for an in-progress Cloud device sign-in started by an agent tool.
//! Keeps a single active attempt per kernel, synchronizes cooperative cancellation
//! with the poller's poll+persist step so an approved credential is never dropped mid-save,
//! and aborts any running poller on kernel shutdown.

use std::sync::Mutex;
use tokio::sync::watch;
use tokio::task::AbortHandle;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudSignInSnapshot {
    pub api_url: String,
    pub user_code: String,
    pub verification_url: String,
    pub expires_at: String,
}

struct PendingCloudSignIn {
    attempt_id: u64,
    snapshot: CloudSignInSnapshot,
    expires_at_ms: Option<i64>,
    cancel_tx: watch::Sender<bool>,
    cancelling: bool,
    abort: Option<AbortHandle>,
}

#[derive(Default)]
struct Inner {
    next_attempt_id: u64,
    pending: Option<PendingCloudSignIn>,
    last_problem: Option<String>,
}

#[derive(Default)]
pub struct CloudAccountSignInState {
    start_lock: tokio::sync::Mutex<()>,
    poll_step_lock: tokio::sync::Mutex<()>,
    inner: Mutex<Inner>,
}

impl CloudAccountSignInState {
    pub fn start_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.start_lock
    }

    /// Serializes a single `/auth/device/poll` + profile-save step against `cancel` so
    /// an already-approved response is never aborted mid-save and `cancel` sees the true
    /// post-poll state.
    pub fn poll_step_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.poll_step_lock
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn active_pending(&self, now_ms: i64) -> Option<CloudSignInSnapshot> {
        let mut inner = self.lock();
        if let Some(pending) = inner.pending.as_ref() {
            if pending.cancelling {
                return None;
            }
            if pending
                .expires_at_ms
                .is_some_and(|expires_at_ms| now_ms >= expires_at_ms)
            {
                if let Some(expired) = inner.pending.take() {
                    let _ = expired.cancel_tx.send(true);
                }
                inner.last_problem =
                    Some("The code expired. Connect again to get a new one.".into());
                return None;
            }
            return Some(pending.snapshot.clone());
        }
        None
    }

    pub fn begin_attempt(
        &self,
        api_url: String,
        user_code: String,
        verification_url: String,
        expires_at: String,
        expires_at_ms: Option<i64>,
    ) -> (u64, watch::Receiver<bool>) {
        let mut inner = self.lock();
        if let Some(previous) = inner.pending.take() {
            let _ = previous.cancel_tx.send(true);
        }
        inner.next_attempt_id = inner.next_attempt_id.saturating_add(1);
        let attempt_id = inner.next_attempt_id;
        let (cancel_tx, cancel_rx) = watch::channel(false);
        inner.last_problem = None;
        inner.pending = Some(PendingCloudSignIn {
            attempt_id,
            snapshot: CloudSignInSnapshot {
                api_url,
                user_code,
                verification_url,
                expires_at,
            },
            expires_at_ms,
            cancel_tx,
            cancelling: false,
            abort: None,
        });
        (attempt_id, cancel_rx)
    }

    /// Attaches the background poller's abort handle (used only on kernel shutdown).
    /// Returns `false` and wakes/aborts immediately if the attempt was already cancelled
    /// or superseded.
    pub fn attach_poller(&self, attempt_id: u64, abort: AbortHandle) -> bool {
        let mut inner = self.lock();
        if let Some(pending) = inner.pending.as_mut() {
            if pending.attempt_id == attempt_id && !pending.cancelling {
                pending.abort = Some(abort);
                return true;
            }
        }
        abort.abort();
        false
    }

    pub fn is_attempt_active(&self, attempt_id: u64) -> bool {
        self.lock()
            .pending
            .as_ref()
            .is_some_and(|pending| pending.attempt_id == attempt_id && !pending.cancelling)
    }

    pub fn finish_attempt(&self, attempt_id: u64, problem: Option<String>) {
        let mut inner = self.lock();
        if inner
            .pending
            .as_ref()
            .is_some_and(|pending| pending.attempt_id == attempt_id)
        {
            inner.pending = None;
            inner.last_problem = problem;
        }
    }

    /// Marks the active attempt as cancelling and wakes a sleeping poller without
    /// hard-aborting an in-flight `/auth/device/poll` save. Returns `Some(attempt_id)`
    /// if a sign-in was active.
    pub fn request_cancel(&self) -> Option<u64> {
        let mut inner = self.lock();
        let pending = inner.pending.as_mut()?;
        if pending.cancelling {
            return None;
        }
        pending.cancelling = true;
        let _ = pending.cancel_tx.send(true);
        Some(pending.attempt_id)
    }

    /// Completes cancellation after `poll_step_lock` has drained any in-flight poll.
    pub fn complete_cancel(&self, attempt_id: u64) -> bool {
        let mut inner = self.lock();
        if inner
            .pending
            .as_ref()
            .is_some_and(|pending| pending.attempt_id == attempt_id)
        {
            inner.pending = None;
            inner.last_problem = None;
            return true;
        }
        false
    }

    pub fn clear_problem(&self) {
        self.lock().last_problem = None;
    }

    pub fn last_problem(&self) -> Option<String> {
        self.lock().last_problem.clone()
    }

    /// Called only on kernel shutdown: wakes and aborts any remaining background poller.
    pub fn shutdown(&self) {
        let mut inner = self.lock();
        inner.last_problem = None;
        if let Some(pending) = inner.pending.take() {
            let _ = pending.cancel_tx.send(true);
            if let Some(abort) = pending.abort {
                abort.abort();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cooperative_cancel_wakes_poller_and_stale_finish_is_ignored() {
        let state = CloudAccountSignInState::default();
        assert!(state.request_cancel().is_none());

        let (a1, mut cancel_rx) = state.begin_attempt(
            "https://cloud.example.test".into(),
            "ABCD-1111".into(),
            "https://cloud.example.test/activate?user_code=ABCD-1111".into(),
            "2099-01-01T00:00:00Z".into(),
            Some(4_070_908_800_000),
        );
        let task = tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => false,
                _ = cancel_rx.wait_for(|&cancelled| cancelled) => true,
            }
        });
        assert!(state.attach_poller(a1, task.abort_handle()));
        assert!(state.is_attempt_active(a1));
        assert_eq!(state.request_cancel(), Some(a1));
        assert!(!state.is_attempt_active(a1));
        assert!(task.await.unwrap());
        assert!(state.complete_cancel(a1));

        // Attaching a poller to an already-cancelled attempt aborts it immediately.
        let late = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        assert!(!state.attach_poller(a1, late.abort_handle()));
        assert!(late.await.unwrap_err().is_cancelled());

        // Starting a new attempt ignores stale finish_attempt from a1.
        let (a2, _) = state.begin_attempt(
            "https://cloud.example.test".into(),
            "EFGH-2222".into(),
            "https://cloud.example.test/activate?user_code=EFGH-2222".into(),
            "2099-01-01T00:00:00Z".into(),
            Some(4_070_908_800_000),
        );
        state.finish_attempt(a1, Some("stale".into()));
        assert!(state.is_attempt_active(a2));
        assert_eq!(state.last_problem(), None);
        assert_eq!(state.active_pending(1_000).unwrap().user_code, "EFGH-2222");
    }

    #[test]
    fn expired_attempt_clears_and_sets_problem() {
        let state = CloudAccountSignInState::default();
        let _ = state.begin_attempt(
            "https://cloud.example.test".into(),
            "DEAD-0000".into(),
            "https://cloud.example.test/activate?user_code=DEAD-0000".into(),
            "2020-01-01T00:00:00Z".into(),
            Some(1_000),
        );
        assert!(state.active_pending(2_000).is_none());
        assert!(state
            .last_problem()
            .as_deref()
            .is_some_and(|msg| msg.contains("expired")));
    }
}
