// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel-owned state for an in-progress Cloud device sign-in started by an agent tool.
//! Keeps a single active attempt per kernel, lets `cancel` abort polling immediately,
//! and aborts any running poller on kernel shutdown.

use std::sync::Mutex;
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
    inner: Mutex<Inner>,
}

impl CloudAccountSignInState {
    pub fn start_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.start_lock
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn active_pending(&self, now_ms: i64) -> Option<CloudSignInSnapshot> {
        let mut inner = self.lock();
        if let Some(pending) = inner.pending.as_ref() {
            if pending
                .expires_at_ms
                .is_some_and(|expires_at_ms| now_ms >= expires_at_ms)
            {
                if let Some(expired) = inner.pending.take() {
                    if let Some(abort) = expired.abort {
                        abort.abort();
                    }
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
    ) -> u64 {
        let mut inner = self.lock();
        if let Some(previous) = inner.pending.take() {
            if let Some(abort) = previous.abort {
                abort.abort();
            }
        }
        inner.next_attempt_id = inner.next_attempt_id.saturating_add(1);
        let attempt_id = inner.next_attempt_id;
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
            abort: None,
        });
        attempt_id
    }

    /// Attaches the background poller's abort handle. Returns `false` and aborts
    /// immediately if the attempt was already cancelled or superseded.
    pub fn attach_poller(&self, attempt_id: u64, abort: AbortHandle) -> bool {
        let mut inner = self.lock();
        if let Some(pending) = inner.pending.as_mut() {
            if pending.attempt_id == attempt_id {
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
            .is_some_and(|pending| pending.attempt_id == attempt_id)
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

    /// Cancels an active pending sign-in and aborts its background poller.
    /// Returns `true` if a sign-in was in progress.
    pub fn cancel(&self) -> bool {
        let mut inner = self.lock();
        inner.last_problem = None;
        let Some(pending) = inner.pending.take() else {
            return false;
        };
        if let Some(abort) = pending.abort {
            abort.abort();
        }
        true
    }

    pub fn clear_on_signed_in(&self) {
        let mut inner = self.lock();
        if let Some(pending) = inner.pending.take() {
            if let Some(abort) = pending.abort {
                abort.abort();
            }
        }
        inner.last_problem = None;
    }

    pub fn last_problem(&self) -> Option<String> {
        self.lock().last_problem.clone()
    }

    pub fn shutdown(&self) {
        let _ = self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancel_aborts_poller_and_stale_finish_is_ignored() {
        let state = CloudAccountSignInState::default();
        assert!(!state.cancel());

        let a1 = state.begin_attempt(
            "https://cloud.example.test".into(),
            "ABCD-1111".into(),
            "https://cloud.example.test/activate?user_code=ABCD-1111".into(),
            "2099-01-01T00:00:00Z".into(),
            Some(4_070_908_800_000),
        );
        let task = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        assert!(state.attach_poller(a1, task.abort_handle()));
        assert!(state.is_attempt_active(a1));
        assert!(state.cancel());
        assert!(!state.is_attempt_active(a1));
        assert!(task.await.unwrap_err().is_cancelled());

        // Attaching a poller to an already-cancelled attempt aborts it immediately.
        let late = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        assert!(!state.attach_poller(a1, late.abort_handle()));
        assert!(late.await.unwrap_err().is_cancelled());

        // Starting a new attempt ignores stale finish_attempt from a1.
        let a2 = state.begin_attempt(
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
