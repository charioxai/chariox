use super::{deadline_ms_from_now, Message, PeerError, Result};
use crate::wire::{FirstBytePoll, Reader, SendOutcome, Writer};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll, Waker},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, watch},
    time::{Instant, Sleep},
};

pub(super) struct Outgoing {
    pub message: Message,
    // A queued request cancelled or dispatch-expired before its first byte is written must not start later.
    pub live: Option<Arc<FrameState>>,
    pub publication: Option<super::publication::Guarded>,
    pub request_id: Option<String>,
    pub dispatch_deadline: Option<Instant>,
    pub execution_timeout: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FramePhase {
    Queued,
    Sent(Instant),
    Retired,
    DispatchExpired,
}

struct FrameInner {
    phase: FramePhase,
    waker: Option<Waker>,
}

/// A request frame is queued, then either admitted on its first written byte,
/// dispatch-expired, or retired: whichever of the writer's first-byte write and
/// the call's settlement comes first decides, exactly once.
pub(super) struct FrameState {
    inner: Mutex<FrameInner>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FirstByteAbort {
    DispatchExpired,
    Retired,
}

impl FrameState {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(FrameInner {
                phase: FramePhase::Queued,
                waker: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, FrameInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Attempts to write byte 0 of the frame atomically with respect to
    /// `retire()` and `expire_before_send()`. While the stream returns
    /// `Poll::Pending` with zero bytes written, `FrameState` stays `Queued` so
    /// both the actor and the `dispatch_deadline` timer keep enforcing the
    /// occurrence deadline.
    fn poll_admit_first_byte(
        &self,
        cx: &mut Context<'_>,
        dispatch_deadline: Option<Instant>,
        dispatch_sleep: &mut Option<Pin<Box<Sleep>>>,
        write_first_byte: &mut dyn FnMut(&mut Context<'_>) -> Poll<std::io::Result<()>>,
    ) -> FirstBytePoll<FirstByteAbort> {
        let mut inner = self.lock();
        match inner.phase {
            FramePhase::Queued => {}
            FramePhase::Retired | FramePhase::DispatchExpired => {
                inner.waker = None;
                return FirstBytePoll::Aborted(FirstByteAbort::Retired);
            }
            FramePhase::Sent(_) => {
                inner.waker = None;
                return FirstBytePoll::Admitted;
            }
        }
        if let Some(sleep) = dispatch_sleep.as_mut() {
            if sleep.as_mut().poll(cx).is_ready() {
                inner.phase = FramePhase::DispatchExpired;
                inner.waker = None;
                return FirstBytePoll::Aborted(FirstByteAbort::DispatchExpired);
            }
        }
        if dispatch_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            inner.phase = FramePhase::DispatchExpired;
            inner.waker = None;
            return FirstBytePoll::Aborted(FirstByteAbort::DispatchExpired);
        }
        match write_first_byte(cx) {
            Poll::Pending => {
                inner.waker = Some(cx.waker().clone());
                FirstBytePoll::Pending
            }
            Poll::Ready(Ok(())) => {
                inner.phase = FramePhase::Sent(Instant::now());
                inner.waker = None;
                FirstBytePoll::Admitted
            }
            Poll::Ready(Err(error)) => {
                inner.waker = None;
                FirstBytePoll::Io(error)
            }
        }
    }

    /// Marks a queued frame as dispatch-expired if its first byte has not yet
    /// been written. Returns true if the frame was never written and is now
    /// `DISPATCH_EXPIRED`.
    pub fn expire_before_send(&self) -> bool {
        let (expired, waker) = {
            let mut inner = self.lock();
            match inner.phase {
                FramePhase::Queued => {
                    inner.phase = FramePhase::DispatchExpired;
                    (true, inner.waker.take())
                }
                FramePhase::DispatchExpired => (true, inner.waker.take()),
                FramePhase::Sent(_) | FramePhase::Retired => (false, None),
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        expired
    }

    /// Whether the call's first byte reached the worker and it has not answered.
    pub fn sent(&self) -> bool {
        matches!(self.lock().phase, FramePhase::Sent(_))
    }

    /// Whether the call expired before its first byte was written to the worker.
    pub fn is_dispatch_expired(&self) -> bool {
        matches!(self.lock().phase, FramePhase::DispatchExpired)
    }

    /// Whether the frame was retired or dispatch-expired before being written.
    pub fn is_stopped(&self) -> bool {
        matches!(
            self.lock().phase,
            FramePhase::Retired | FramePhase::DispatchExpired
        )
    }

    /// The instant the writer's first byte was accepted by the stream, while live.
    pub fn sent_at(&self) -> Option<Instant> {
        match self.lock().phase {
            FramePhase::Sent(instant) => Some(instant),
            _ => None,
        }
    }

    /// Retires the call; true when its first byte had already been written to the worker.
    pub fn retire(&self) -> bool {
        let (was_sent, waker) = {
            let mut inner = self.lock();
            let was_sent = matches!(inner.phase, FramePhase::Sent(_));
            inner.phase = FramePhase::Retired;
            (was_sent, inner.waker.take())
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        was_sent
    }
}

pub(super) async fn read<T: AsyncRead + Unpin>(
    mut reader: Reader<T>,
    incoming: mpsc::Sender<Result<Message>>,
    mut stopped: watch::Receiver<bool>,
    budget: Duration,
) {
    loop {
        let message = tokio::select! { biased;
            _ = stop(&mut stopped) => return,
            result = reader.receive(budget) => result.map_err(|_| PeerError::Io),
        };
        let failed = message.is_err();
        tokio::select! { biased;
            _ = stop(&mut stopped) => return,
            result = incoming.send(message) => if result.is_err() { return; },
        }
        if failed {
            return;
        }
    }
}

pub(super) async fn write<T: AsyncWrite + Unpin>(
    mut writer: Writer<T>,
    mut outgoing: mpsc::Receiver<Outgoing>,
    published: mpsc::Sender<super::publication::Ack>,
    dispatch_expired: mpsc::Sender<String>,
    incoming: mpsc::Sender<Result<Message>>,
    mut stopped: watch::Receiver<bool>,
    budget: Duration,
) {
    loop {
        let mut item = tokio::select! { biased;
            _ = stop(&mut stopped) => return,
            item = outgoing.recv() => match item {Some(item)=>item,None=>return},
        };
        if let Some(live) = item.live.as_ref() {
            if live.is_stopped() {
                continue;
            }
            let dispatch_deadline = item.dispatch_deadline;
            let execution_timeout = item.execution_timeout;
            let mut dispatch_sleep =
                dispatch_deadline.map(|deadline| Box::pin(tokio::time::sleep_until(deadline)));
            let send_result = tokio::select! { biased;
                _ = stop(&mut stopped) => return,
                result = writer.send_gated(
                    &mut item.message,
                    budget,
                    |cx, write_first_byte| {
                        live.poll_admit_first_byte(
                            cx,
                            dispatch_deadline,
                            &mut dispatch_sleep,
                            write_first_byte,
                        )
                    },
                    |message| {
                        let Some(timeout) = execution_timeout else {
                            return false;
                        };
                        let Ok(fresh_deadline_ms) = deadline_ms_from_now(timeout) else {
                            return false;
                        };
                        if let Message::Request { deadline_ms, .. } = message {
                            *deadline_ms = fresh_deadline_ms;
                            true
                        } else {
                            false
                        }
                    },
                ) => result,
            };
            match send_result {
                Ok(SendOutcome::Sent) | Ok(SendOutcome::Aborted(FirstByteAbort::Retired)) => {
                    continue;
                }
                Ok(SendOutcome::Aborted(FirstByteAbort::DispatchExpired)) => {
                    if let Some(id) = item.request_id.take() {
                        tokio::select! { biased;
                            _ = stop(&mut stopped) => return,
                            result = dispatch_expired.send(id) => if result.is_err() { return; },
                        }
                    }
                    continue;
                }
                Err(_) => {
                    tokio::select! { biased;
                        _ = stop(&mut stopped) => {},
                        _ = incoming.send(Err(PeerError::Io)) => {},
                    }
                    return;
                }
            }
        }
        if item
            .publication
            .as_ref()
            .is_some_and(|guard| guard.stopped())
        {
            let ack = item.publication.take().unwrap().complete(false);
            tokio::select! { biased;
                _ = stop(&mut stopped) => return,
                result = published.send(ack) => if result.is_err() { return; },
            }
            continue;
        }
        let result = if let Some(guard) = &mut item.publication {
            // Once any frame write may have started, cancellation closes both
            // halves. The channel can never continue from a partial reply.
            tokio::select! { biased;
                _ = stop(&mut stopped) => return,
                _ = stop(&mut guard.cancellation) => Err(crate::wire::WireError::Invalid("reply publication stopped")),
                _ = tokio::time::sleep_until(guard.deadline) => Err(crate::wire::WireError::Invalid("reply publication stopped")),
                result = writer.send(&item.message,budget) => result,
            }
        } else {
            tokio::select! { biased;
                _ = stop(&mut stopped) => return,
                result = writer.send(&item.message,budget) => result,
            }
        };
        if result.is_err() {
            tokio::select! { biased;
                _ = stop(&mut stopped) => {},
                _ = incoming.send(Err(PeerError::Io)) => {},
            }
            return;
        }
        if let Some(guard) = item.publication.take() {
            let ack = guard.complete(true);
            tokio::select! { biased;
                _ = stop(&mut stopped) => return,
                result = published.send(ack) => if result.is_err() { return; },
            }
        }
    }
}

pub(super) async fn stop(receiver: &mut watch::Receiver<bool>) {
    while !*receiver.borrow_and_update() {
        if receiver.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod frame_tests {
    use super::{FirstByteAbort, FrameState};
    use crate::wire::FirstBytePoll;
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        task::{Context, Poll, Wake, Waker},
        time::Duration,
    };
    use tokio::time::Instant;

    struct FlagWaker(AtomicBool);
    impl Wake for FlagWaker {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Release);
        }
    }

    fn test_waker() -> (Arc<FlagWaker>, Waker) {
        let flag = Arc::new(FlagWaker(AtomicBool::new(false)));
        let waker = Waker::from(flag.clone());
        (flag, waker)
    }

    #[test]
    fn only_a_first_byte_admitted_request_is_owed_a_response() {
        let (_, waker) = test_waker();
        let mut cx = Context::from_waker(&waker);

        // Retired while queued: never written, owes nothing.
        let queued = FrameState::new();
        assert!(!queued.retire());
        let mut none_sleep = None;
        let mut called = false;
        assert!(matches!(
            queued.poll_admit_first_byte(&mut cx, None, &mut none_sleep, &mut |_| {
                called = true;
                Poll::Ready(Ok(()))
            }),
            FirstBytePoll::Aborted(FirstByteAbort::Retired)
        ));
        assert!(!called);

        // Pending first write keeps frame queued; retiring wakes the writer and owes nothing.
        let (pending_flag, pending_waker) = test_waker();
        let mut pending_cx = Context::from_waker(&pending_waker);
        let pending = FrameState::new();
        assert!(matches!(
            pending.poll_admit_first_byte(&mut pending_cx, None, &mut none_sleep, &mut |_| {
                Poll::Pending
            }),
            FirstBytePoll::Pending
        ));
        assert!(!pending.sent());
        assert!(pending.sent_at().is_none());
        assert!(!pending.retire());
        assert!(pending_flag.0.load(Ordering::Acquire));

        // Written first byte: its retirement is owed the worker's terminal response.
        let written = FrameState::new();
        assert!(matches!(
            written.poll_admit_first_byte(&mut cx, None, &mut none_sleep, &mut |_| {
                Poll::Ready(Ok(()))
            }),
            FirstBytePoll::Admitted
        ));
        assert!(written.sent_at().is_some());
        assert!(written.retire());
    }

    #[test]
    fn dispatch_deadline_stays_active_while_first_byte_is_pending() {
        let (flag, waker) = test_waker();
        let mut cx = Context::from_waker(&waker);
        let mut none_sleep = None;

        // Already elapsed before first byte write -> DispatchExpired with zero bytes written.
        let expired = FrameState::new();
        let past = Instant::now() - Duration::from_millis(1);
        let mut wrote = false;
        assert!(matches!(
            expired.poll_admit_first_byte(&mut cx, Some(past), &mut none_sleep, &mut |_| {
                wrote = true;
                Poll::Ready(Ok(()))
            }),
            FirstBytePoll::Aborted(FirstByteAbort::DispatchExpired)
        ));
        assert!(!wrote);
        assert!(!expired.sent());
        assert!(expired.is_dispatch_expired());
        assert!(expired.sent_at().is_none());
        assert!(!expired.retire());

        // Pending first write still allows actor expiry and wakes the writer.
        let blocked = FrameState::new();
        let future = Instant::now() + Duration::from_secs(1);
        assert!(matches!(
            blocked.poll_admit_first_byte(&mut cx, Some(future), &mut none_sleep, &mut |_| {
                Poll::Pending
            }),
            FirstBytePoll::Pending
        ));
        assert!(!blocked.sent());
        assert!(blocked.expire_before_send());
        assert!(flag.0.load(Ordering::Acquire));
        assert!(matches!(
            blocked.poll_admit_first_byte(&mut cx, Some(future), &mut none_sleep, &mut |_| {
                Poll::Ready(Ok(()))
            }),
            FirstBytePoll::Aborted(FirstByteAbort::Retired)
        ));
        assert!(!blocked.sent());
    }
}
