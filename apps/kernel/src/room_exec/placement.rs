//! A launch held before start can run on another owned kernel instead.
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::stream::{FuturesUnordered, StreamExt as _};
use tokio::sync::{watch, Semaphore};

use super::{ExecOutput, ExecState, LaunchIntent};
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
    fn state<'a>(&'a self, exec_id: &'a str) -> PlacementFuture<'a, Option<ExecState>>;
}

/// One decision to run a held launch elsewhere, taken while it was queued.
pub(super) struct Placed {
    pub(super) target: Arc<dyn ExecPlacement>,
    pub(super) attributed_agent: Option<String>,
    /// The launch's exec id there, once that kernel took it.
    pub(super) remote_id: OnceLock<String>,
    /// That kernel said the launch runs (or ran): it is held there no more.
    pub(super) started_there: AtomicBool,
    /// Coordinates one in-flight ask per launch and shares its latest answer.
    state: Mutex<AskState>,
    /// Bumped whenever an in-flight ask ends so waiting lists wake without polling.
    ask_events: watch::Sender<u64>,
}

#[derive(Default)]
struct AskState {
    /// When a list last asked that kernel how it holds the launch.
    asked_at: Option<Instant>,
    /// True while one list owns the single in-flight ask for this launch.
    in_flight: bool,
    /// How the most recent ask ended.
    last_end: Option<AskEnd>,
    /// That kernel's latest answer; `None` before one, or once it lists the launch no more.
    there: Option<ExecState>,
    /// When that answer came.
    answered_at: Option<Instant>,
}

#[derive(Clone, Copy)]
enum AskEnd {
    /// The ask finished (answered, failed, or gave the target a substantial probe window).
    Settled(Instant),
    /// The ask was dropped or cut short by its caller's remaining budget.
    Interrupted,
}

pub(super) enum AskOutcome {
    /// This launch has a usable answer (`Queued`, `Running`, or `Finished`) for this list.
    Answered,
    /// This launch did not yield a usable answer within this list's attempt.
    Unresolved,
    /// Another list is currently asking this launch; join until it finishes or the list's wait
    /// bound expires.
    InFlight(InFlightAsk),
}

pub(super) struct InFlightAsk {
    placed: Arc<Placed>,
    events: watch::Receiver<u64>,
}

enum InFlightResult {
    /// The joined ask yielded a usable answer for this list.
    Answered,
    /// The joined ask settled without a usable answer.
    Done,
    /// The joined ask was interrupted before settling; a waiting list may take over.
    Retry(Arc<Placed>),
}

type InFlightFuture = Pin<Box<dyn Future<Output = InFlightResult> + Send>>;

/// Waits on other lists' in-flight asks until all joined asks finish or the list's wait bound
/// expires. Once this list has at least one usable answer (`already_answered` or a joined
/// `Answered`), remaining in-flight asks get a bounded `PLACED_IN_FLIGHT_GRACE` window (clamped
/// to `deadline`) so slower responsive siblings are captured without blocking for the full
/// `PLACED_STATE_WAIT` on silent peers. Interrupted asks are retried up to `max_asks` at a time.
pub(super) async fn wait_for_in_flight(
    in_flight: Vec<InFlightAsk>,
    listed_at: Instant,
    deadline: tokio::time::Instant,
    already_answered: bool,
    max_asks: usize,
) {
    let now = tokio::time::Instant::now();
    if in_flight.is_empty() || now >= deadline {
        return;
    }
    let mut answered = already_answered;
    let mut wait_deadline = if already_answered {
        deadline.min(now + super::PLACED_IN_FLIGHT_GRACE)
    } else {
        deadline
    };
    let permits = Arc::new(Semaphore::new(max_asks));
    let mut waiting: FuturesUnordered<InFlightFuture> = in_flight
        .into_iter()
        .map(|ask| Box::pin(ask.wait_for_end(listed_at)) as InFlightFuture)
        .collect();
    while let Ok(Some(result)) = tokio::time::timeout_at(wait_deadline, waiting.next()).await {
        match result {
            InFlightResult::Answered => {
                if !answered {
                    answered = true;
                    wait_deadline = wait_deadline
                        .min(tokio::time::Instant::now() + super::PLACED_IN_FLIGHT_GRACE);
                }
            }
            InFlightResult::Done => {}
            InFlightResult::Retry(placed) => {
                let permits = Arc::clone(&permits);
                let retry_deadline = wait_deadline;
                waiting.push(Box::pin(async move {
                    let Ok(permit) = permits.acquire_owned().await else {
                        return InFlightResult::Done;
                    };
                    match placed.try_ask(listed_at, retry_deadline).await {
                        AskOutcome::Answered => InFlightResult::Answered,
                        AskOutcome::Unresolved => InFlightResult::Done,
                        AskOutcome::InFlight(ask) => {
                            drop(permit);
                            ask.wait_for_end(listed_at).await
                        }
                    }
                }));
            }
        }
    }
}

fn is_usable_state(state: &Option<ExecState>) -> bool {
    matches!(
        state,
        Some(ExecState::Queued { .. } | ExecState::Running | ExecState::Finished)
    )
}

struct InFlightGuard<'a> {
    placed: &'a Placed,
    deadline: tokio::time::Instant,
    ask_budget: Duration,
    finished: bool,
}

impl<'a> InFlightGuard<'a> {
    fn new(placed: &'a Placed, deadline: tokio::time::Instant) -> Self {
        let ask_budget = deadline.saturating_duration_since(tokio::time::Instant::now());
        Self {
            placed,
            deadline,
            ask_budget,
            finished: false,
        }
    }

    fn timeout_is_settled(&self) -> bool {
        self.ask_budget >= super::PLACED_STATE_WAIT / 2
    }

    fn finish(mut self, settled: bool, answer: Option<Option<ExecState>>) -> bool {
        self.finished = true;
        let mut state = self.placed.state.lock().expect("placed launch poisoned");
        let now = Instant::now();
        let answered = answer.is_some();
        if let Some(there) = answer {
            self.placed.seen_there_locked(&mut state, there, now);
        }
        state.in_flight = false;
        state.last_end = Some(if settled {
            AskEnd::Settled(now)
        } else {
            AskEnd::Interrupted
        });
        let usable = answered
            && (self.placed.started_there.load(Ordering::Acquire) || is_usable_state(&state.there));
        self.placed.ask_events.send_modify(|rev| *rev += 1);
        usable
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let settled = tokio::time::Instant::now() >= self.deadline && self.timeout_is_settled();
        let mut state = self.placed.state.lock().expect("placed launch poisoned");
        state.in_flight = false;
        state.last_end = Some(if settled {
            AskEnd::Settled(Instant::now())
        } else {
            AskEnd::Interrupted
        });
        self.placed.ask_events.send_modify(|rev| *rev += 1);
    }
}

impl InFlightAsk {
    async fn wait_for_end(mut self, listed_at: Instant) -> InFlightResult {
        loop {
            if let Some(result) = self.placed.check_in_flight(listed_at) {
                return result;
            }
            if self.events.changed().await.is_err() {
                return InFlightResult::Done;
            }
        }
    }
}

impl Placed {
    pub(super) fn new(target: Arc<dyn ExecPlacement>, attributed_agent: Option<String>) -> Self {
        let (ask_events, _) = watch::channel(0);
        Self {
            target,
            attributed_agent,
            remote_id: OnceLock::new(),
            started_there: AtomicBool::new(false),
            state: Mutex::new(AskState::default()),
            ask_events,
        }
    }

    pub(super) fn asked_at(&self) -> Option<Instant> {
        self.state.lock().expect("placed launch poisoned").asked_at
    }

    fn has_usable_answer_locked(&self, state: &AskState, listed_at: Instant) -> bool {
        self.started_there.load(Ordering::Acquire)
            || (state.answered_at.is_some_and(|at| at >= listed_at)
                && is_usable_state(&state.there))
    }

    fn check_in_flight(self: &Arc<Self>, listed_at: Instant) -> Option<InFlightResult> {
        let state = self.state.lock().expect("placed launch poisoned");
        if self.has_usable_answer_locked(&state, listed_at) {
            return Some(InFlightResult::Answered);
        }
        if state.in_flight {
            return None;
        }
        match state.last_end {
            Some(AskEnd::Settled(at)) if at >= listed_at => Some(InFlightResult::Done),
            _ => Some(InFlightResult::Retry(Arc::clone(self))),
        }
    }

    /// Asks that kernel how it holds the launch, for a list that began at `listed_at`, one list at
    /// a time. If another list is already asking this launch, returns an [`InFlightAsk`] handle
    /// without blocking the caller's concurrency slot so free launches can still be asked first.
    pub(super) async fn try_ask(
        self: &Arc<Self>,
        listed_at: Instant,
        deadline: tokio::time::Instant,
    ) -> AskOutcome {
        let remote_id = {
            let mut state = self.state.lock().expect("placed launch poisoned");
            if self.has_usable_answer_locked(&state, listed_at) {
                return AskOutcome::Answered;
            }
            if state.answered_at.is_some_and(|at| at >= listed_at) {
                return AskOutcome::Unresolved;
            }
            if tokio::time::Instant::now() >= deadline {
                return AskOutcome::Unresolved;
            }
            if state.in_flight {
                let events = self.ask_events.subscribe();
                return AskOutcome::InFlight(InFlightAsk {
                    placed: Arc::clone(self),
                    events,
                });
            }
            let Some(remote_id) = self.remote_id.get() else {
                return AskOutcome::Unresolved;
            };
            state.in_flight = true;
            state.asked_at = Some(Instant::now());
            remote_id
        };
        let guard = InFlightGuard::new(self, deadline);
        match tokio::time::timeout_at(deadline, self.target.state(remote_id)).await {
            Ok(Ok(there)) => {
                if guard.finish(true, Some(there)) {
                    AskOutcome::Answered
                } else {
                    AskOutcome::Unresolved
                }
            }
            Ok(Err(_)) => {
                guard.finish(true, None);
                AskOutcome::Unresolved
            }
            Err(_) => {
                // Only mark a timeout settled when this ask gave the target a substantial probe
                // window; a probe cut short by a nearly-spent list deadline may still be retried.
                let settled = guard.timeout_is_settled();
                guard.finish(settled, None);
                AskOutcome::Unresolved
            }
        }
    }

    fn seen_there_locked(&self, state: &mut AskState, there: Option<ExecState>, now: Instant) {
        if self.started_there.load(Ordering::Acquire) {
            return;
        }
        if matches!(there, Some(ExecState::Running | ExecState::Finished)) {
            self.started_there.store(true, Ordering::Release);
        }
        state.there = there;
        state.answered_at = Some(now);
    }

    pub(super) fn last_seen_there(&self) -> Option<ExecState> {
        self.state
            .lock()
            .expect("placed launch poisoned")
            .there
            .clone()
    }
}
