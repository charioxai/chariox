use std::time::{Duration, Instant};

pub(super) const DEFAULT_ANTIGRAVITY_TURN_STALL_TIMEOUT: Duration = Duration::from_secs(120);
pub(super) const DEFAULT_ANTIGRAVITY_IDLE_SETTLE_GRACE: Duration = Duration::from_secs(5);
/// Hard silence ceiling while an Antigravity native tool remains in `active_tool_ids` (no
/// subsequent model output and no `Stop` hook, and not waiting on a Chariox MCP tool call).
/// Matches `STALLED_AFTER_MS` (10 min) so normal foreground commands finish untouched while
/// a synchronously hung tool or dropped terminal update can never wedge a turn indefinitely.
pub(super) const DEFAULT_ANTIGRAVITY_ACTIVE_TOOL_STALL_TIMEOUT: Duration = Duration::from_secs(600);
/// Maximum time an accepted steering message may sit unclaimed while Antigravity is paused in
/// `continuation-paused` with zero turn progress before settling the stalled turn.
pub(super) const DEFAULT_ANTIGRAVITY_UNCLAIMED_STEER_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AntigravityTurnStallAction {
    Wait,
    Restart,
    Fail,
}

#[derive(Debug, Default)]
pub(super) struct AntigravityTurnWatchdog {
    last_activity_at: Option<Instant>,
    restart_count: u8,
    saw_runtime_message: bool,
}

impl AntigravityTurnWatchdog {
    pub(super) fn begin(&mut self, now: Instant) {
        self.last_activity_at = Some(now);
        self.restart_count = 0;
        self.saw_runtime_message = false;
    }

    pub(super) fn record_runtime_message(&mut self, now: Instant) {
        if self.last_activity_at.is_some() {
            self.last_activity_at = Some(now);
            self.saw_runtime_message = true;
        }
    }

    pub(super) fn record_restart(&mut self, now: Instant) {
        self.last_activity_at = Some(now);
        self.restart_count = self.restart_count.saturating_add(1);
        self.saw_runtime_message = false;
    }

    pub(super) fn settle(&mut self) {
        self.last_activity_at = None;
        self.restart_count = 0;
        self.saw_runtime_message = false;
    }

    #[cfg(test)]
    pub(super) fn backdate_last_activity(&mut self, by: Duration) {
        if let Some(last) = self.last_activity_at {
            self.last_activity_at = Some(last.checked_sub(by).unwrap_or(last));
        }
    }

    pub(super) fn silent_for(&self, now: Instant) -> Option<Duration> {
        self.last_activity_at
            .map(|last| now.saturating_duration_since(last))
    }

    pub(super) fn action(
        &self,
        now: Instant,
        stall_timeout: Duration,
    ) -> AntigravityTurnStallAction {
        let Some(last_activity_at) = self.last_activity_at else {
            return AntigravityTurnStallAction::Wait;
        };
        if now.saturating_duration_since(last_activity_at) < stall_timeout {
            return AntigravityTurnStallAction::Wait;
        }
        if self.restart_count == 0 && !self.saw_runtime_message {
            AntigravityTurnStallAction::Restart
        } else {
            AntigravityTurnStallAction::Fail
        }
    }
}

pub(super) fn antigravity_turn_stall_timeout() -> Duration {
    std::env::var("CHARIOX_ANTIGRAVITY_TURN_STALL_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_ANTIGRAVITY_TURN_STALL_TIMEOUT)
}

pub(super) fn antigravity_idle_settle_grace() -> Duration {
    std::env::var("CHARIOX_ANTIGRAVITY_IDLE_SETTLE_GRACE_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_ANTIGRAVITY_IDLE_SETTLE_GRACE)
}

pub(super) fn antigravity_active_tool_stall_timeout() -> Duration {
    std::env::var("CHARIOX_ANTIGRAVITY_ACTIVE_TOOL_STALL_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_ANTIGRAVITY_ACTIVE_TOOL_STALL_TIMEOUT)
}

pub(super) fn antigravity_unclaimed_steer_timeout() -> Duration {
    std::env::var("CHARIOX_ANTIGRAVITY_UNCLAIMED_STEER_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_ANTIGRAVITY_UNCLAIMED_STEER_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STALL: Duration = Duration::from_secs(120);

    #[test]
    fn restarts_once_when_antigravity_never_acknowledges_the_turn() {
        let started = Instant::now();
        let mut watchdog = AntigravityTurnWatchdog::default();
        watchdog.begin(started);

        assert_eq!(
            watchdog.action(started + STALL - Duration::from_secs(1), STALL),
            AntigravityTurnStallAction::Wait
        );
        assert_eq!(
            watchdog.action(started + STALL, STALL),
            AntigravityTurnStallAction::Restart
        );
        watchdog.record_restart(started + STALL);
        assert_eq!(
            watchdog.action(started + 2 * STALL, STALL),
            AntigravityTurnStallAction::Fail
        );
    }

    #[test]
    fn never_replays_a_turn_after_any_runtime_message() {
        let started = Instant::now();
        let mut watchdog = AntigravityTurnWatchdog::default();
        watchdog.begin(started);
        watchdog.record_runtime_message(started + Duration::from_secs(10));

        assert_eq!(
            watchdog.action(started + Duration::from_secs(129), STALL),
            AntigravityTurnStallAction::Wait
        );
        assert_eq!(
            watchdog.action(started + Duration::from_secs(130), STALL),
            AntigravityTurnStallAction::Fail
        );
    }

    #[test]
    fn settled_watchdogs_stay_idle() {
        let started = Instant::now();
        let mut watchdog = AntigravityTurnWatchdog::default();
        watchdog.begin(started);
        watchdog.settle();

        assert_eq!(
            watchdog.action(started + 3 * STALL, STALL),
            AntigravityTurnStallAction::Wait
        );
    }
}
