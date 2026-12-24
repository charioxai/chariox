use super::*;

/// How soon a deadline that a check could not settle is looked at again.
const RETRY: Duration = Duration::from_millis(10);

impl Actor {
    /// When `expire` or `dispatch_calls` next has something to do without a
    /// frame, a command or a dropped caller waking the actor first. None while
    /// nothing has a deadline: an idle peer sets no timer at all.
    pub(super) fn next_check(&self) -> Option<Instant> {
        // Read before the frame states below: a frame the writer sends in
        // between then ends no earlier than `now` plus its timeout.
        let now = Instant::now();
        let next = self
            .pending
            .values()
            .map(
                |entry| match (entry.dispatch_deadline, entry.execution_timeout) {
                    // The writer starts the execution timeout without telling us.
                    (Some(dispatch), Some(timeout)) if !entry.live.sent() => {
                        dispatch.min(now + timeout)
                    }
                    _ => entry.execution_deadline(),
                },
            )
            .chain(
                self.waiting
                    .iter()
                    .map(|call| call.dispatch_deadline.unwrap_or(call.deadline)),
            )
            .chain(
                self.broker_waiting
                    .iter()
                    .map(|entry| entry.request.deadline),
            )
            .chain(
                self.active
                    .values()
                    .filter(|entry| !entry.replied)
                    .map(|entry| entry.deadline),
            )
            .chain(
                self.publishing
                    .values()
                    .filter(|entry| {
                        entry.failure.is_none() && !entry.finished.load(Ordering::Acquire)
                    })
                    .map(|entry| entry.deadline),
            )
            .chain(self.cancelled.values().map(|entry| entry.deadline))
            .min()?;
        Some(match self.checked {
            Some(checked) if next <= checked => checked + RETRY,
            _ => next,
        })
    }
}
