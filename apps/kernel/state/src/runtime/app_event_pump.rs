// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! One bounded background pass shared by every clone of AppControl. The existing
//! transport pump supplies ticks; this component owns no scheduler or thread.
//! A wake rouses the transport pump at once, and while a wake or backlog is
//! pending the pump tells it when its next pass is due, so passes follow the
//! one-second floor instead of the idle tick.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub type AppCursor = (String, String);
#[derive(Clone)]
pub struct AppEventPump(Arc<Inner>);
struct Inner {
    state: Mutex<State>,
    wake: tokio::sync::Notify,
    idle: tokio::sync::Notify,
}
struct State {
    in_flight: bool,
    stopped: bool,
    gate_due: Option<Instant>,
    wake: bool,
    /// The last pass left work behind (more receipts, sessions or cleanup).
    more: bool,
    next: Instant,
    delivery: Option<AppCursor>,
    maintenance: Option<AppCursor>,
    dispatch: Option<String>,
    /// When each session's refused dispatch was last logged, and how many
    /// passes since stayed silent.
    refusal_logged: HashMap<String, (Instant, u64)>,
}
/// A session whose queued work stays refused is logged once a minute.
const REFUSAL_LOG_INTERVAL: Duration = Duration::from_secs(60);
pub struct AppEventPass {
    inner: Arc<Inner>,
    delivery: Option<AppCursor>,
    maintenance: Option<AppCursor>,
    dispatch: Option<String>,
    finished: bool,
}
impl Default for AppEventPump {
    fn default() -> Self {
        Self::new()
    }
}

impl AppEventPump {
    pub fn new() -> Self {
        Self(Arc::new(Inner {
            state: Mutex::new(State {
                in_flight: false,
                stopped: false,
                gate_due: None,
                wake: true,
                more: false,
                next: Instant::now(),
                delivery: None,
                maintenance: None,
                dispatch: None,
                refusal_logged: HashMap::new(),
            }),
            wake: tokio::sync::Notify::new(),
            idle: tokio::sync::Notify::new(),
        }))
    }
    pub fn set_gate_due(&self, due: Option<Instant>) {
        self.0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .gate_due = due;
    }
    pub fn wake(&self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.stopped {
            return;
        }
        state.wake = true;
        drop(state);
        // The transport pump may be asleep for its whole idle tick: a card change
        // otherwise waits up to five seconds to leave this kernel. A wake while it
        // is awake stays stored for its next wait.
        self.0.wake.notify_one();
    }
    /// Resolves on the next wake, or at once for a wake no one waited for yet.
    pub async fn woken(&self) {
        self.0.wake.notified().await;
    }
    /// Prevents any new pass from starting.
    pub fn stop(&self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.stopped = true;
        state.wake = false;
    }
    /// Resolves once no pass is in flight (and its caller has dropped its `AppEventPass`).
    pub async fn wait_idle(&self) {
        loop {
            let idle = self.0.idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            if !self
                .0
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .in_flight
            {
                return;
            }
            idle.await;
        }
    }
    /// When the next pass should run: only while a wake or backlog waits, and
    /// never before the one-second floor. A pass runs on its own task, so while
    /// one is in flight the transport keeps its short tick to see it finish.
    pub fn next_due(&self) -> Option<Instant> {
        let state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.stopped {
            return None;
        }
        let active = (state.in_flight || state.wake || state.more).then_some(state.next);
        match (active, state.gate_due) {
            (Some(a), Some(b)) => Some(a.min(b.max(state.next))),
            (a, b) => a.or(b.map(|b| b.max(state.next))),
        }
    }
    pub fn try_begin(&self) -> Option<AppEventPass> {
        self.try_begin_at(Instant::now())
    }
    fn try_begin_at(&self, now: Instant) -> Option<AppEventPass> {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.stopped || state.in_flight || now < state.next {
            return None;
        }
        state.in_flight = true;
        state.wake = false;
        Some(AppEventPass {
            inner: self.0.clone(),
            delivery: state.delivery.clone(),
            maintenance: state.maintenance.clone(),
            dispatch: state.dispatch.clone(),
            finished: false,
        })
    }
}
impl AppEventPass {
    /// `Some(passes kept silent)` when `session_id`'s refusal is due in the
    /// log, `None` when it was logged less than a minute ago.
    pub fn refusal_log_due(&self, session_id: &str) -> Option<u64> {
        let now = Instant::now();
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        match state.refusal_logged.get_mut(session_id) {
            Some((logged, silent)) if now.duration_since(*logged) < REFUSAL_LOG_INTERVAL => {
                *silent += 1;
                None
            }
            slot => {
                let silent = slot.map_or(0, |(_, silent)| *silent);
                state
                    .refusal_logged
                    .insert(session_id.to_string(), (now, 0));
                Some(silent)
            }
        }
    }
    pub fn delivery_after(&self) -> Option<(&str, &str)> {
        self.delivery
            .as_ref()
            .map(|(a, b)| (a.as_str(), b.as_str()))
    }
    pub fn maintenance_after(&self) -> Option<(&str, &str)> {
        self.maintenance
            .as_ref()
            .map(|(a, b)| (a.as_str(), b.as_str()))
    }
    pub fn dispatch_after(&self) -> Option<&str> {
        self.dispatch.as_deref()
    }
    /// Records the pass's cursors and backlog while keeping `in_flight` held
    /// until `AppEventPass::drop`, so callers can drop runtime/store handles
    /// before waking `wait_idle()`.
    pub fn record_outcome(
        &mut self,
        delivery: Option<AppCursor>,
        maintenance: Option<AppCursor>,
        dispatch: Option<String>,
        more: bool,
    ) {
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.delivery = delivery;
        state.maintenance = maintenance;
        state.dispatch = dispatch;
        state.more = more;
        // Backlog and wakes cannot bypass the monotonic interval. In particular,
        // an unsubmitted Ready run blocked on a workspace must not busy-loop.
        state.next = Instant::now() + Duration::from_secs(1);
        self.finished = true;
    }
    pub fn finish(
        mut self,
        delivery: Option<AppCursor>,
        maintenance: Option<AppCursor>,
        dispatch: Option<String>,
        more: bool,
    ) {
        self.record_outcome(delivery, maintenance, dispatch, more);
    }
}
impl Drop for AppEventPass {
    fn drop(&mut self) {
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.finished {
            state.next = Instant::now() + Duration::from_secs(1);
        }
        state.in_flight = false;
        drop(state);
        self.inner.idle.notify_waiters();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_pass_keeps_wakes_and_cursors_across_cancellation() {
        let pump = AppEventPump::new();
        let clone = pump.clone();
        let first = pump.try_begin().unwrap();
        assert!(clone.try_begin().is_none());
        clone.wake();
        first.finish(
            Some(("owner".into(), "app".into())),
            None,
            Some("session".into()),
            false,
        );
        assert!(clone.try_begin().is_none());
        let next = clone
            .try_begin_at(Instant::now() + Duration::from_secs(2))
            .unwrap();
        assert_eq!(next.delivery_after(), Some(("owner", "app")));
        assert_eq!(next.dispatch_after(), Some("session"));
        drop(next);
        assert!(pump.try_begin().is_none());
        let next = pump
            .try_begin_at(Instant::now() + Duration::from_secs(2))
            .unwrap();
        assert_eq!(next.delivery_after(), Some(("owner", "app")));
        next.finish(None, None, None, true);
        assert!(pump.try_begin().is_none());
        pump.wake();
        assert!(pump.try_begin().is_none());
        assert!(pump
            .try_begin_at(Instant::now() + Duration::from_secs(2))
            .is_some());
    }

    #[test]
    fn a_backlog_or_wake_makes_the_next_pass_due_at_the_floor_and_idle_does_not() {
        let pump = AppEventPump::new();
        // A new pump starts with a wake: its first pass is due now.
        assert!(pump.next_due().is_some_and(|due| due <= Instant::now()));
        let pass = pump.try_begin().unwrap();
        // The transport polls soon while a pass runs, to see whether it left
        // a backlog; the pass itself stays exclusive.
        assert!(pump.next_due().is_some());
        assert!(pump.try_begin().is_none());
        let before = Instant::now();
        pass.finish(None, None, None, true);
        let due = pump.next_due().expect("a backlog keeps the pump due");
        assert!(due >= before + Duration::from_secs(1));
        assert!(due <= Instant::now() + Duration::from_secs(1));

        let pass = pump.try_begin_at(due).unwrap();
        pass.finish(None, None, None, false);
        assert_eq!(
            pump.next_due(),
            None,
            "idle: the transport's idle tick is enough"
        );

        // A wake while a pass runs (a worker was published) is not lost.
        let pass = pump
            .try_begin_at(Instant::now() + Duration::from_secs(2))
            .unwrap();
        pump.wake();
        pass.finish(None, None, None, false);
        assert!(pump.next_due().is_some());
    }

    #[tokio::test]
    async fn stop_and_wait_holds_until_recorded_pass_drops() {
        let pump = AppEventPump::new();
        let mut pass = pump.try_begin().unwrap();
        pump.stop();
        assert!(pump.try_begin().is_none());
        assert!(pump.next_due().is_none());

        let wait_pump = pump.clone();
        let wait_task = tokio::spawn(async move {
            wait_pump.wait_idle().await;
        });

        // record_outcome persists cursors without releasing in_flight early.
        pass.record_outcome(Some(("owner".into(), "app".into())), None, None, true);
        tokio::task::yield_now().await;
        assert!(!wait_task.is_finished());

        drop(pass);
        tokio::time::timeout(Duration::from_secs(2), wait_task)
            .await
            .expect("wait_idle must resolve when AppEventPass drops")
            .unwrap();
        assert!(pump
            .try_begin_at(Instant::now() + Duration::from_secs(5))
            .is_none());
    }
}
