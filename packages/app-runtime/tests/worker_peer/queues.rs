use super::*;

#[tokio::test]
async fn sixty_four_running_sixteen_queued_then_busy_and_cancel_waits_for_ack() {
    let (host, stream) = tokio::io::duplex(256 * 1024);
    let (peer, _events, task) = WorkerPeer::start(
        Channel::new(host, "1".into(), Sender::Worker).unwrap(),
        null_broker(),
        PeerLimits::default(),
    )
    .unwrap();
    let mut worker = worker(stream);
    let mut calls = Vec::new();
    for _ in 0..80 {
        let slot = peer
            .reserve(BUDGET)
            .expect("64 running plus 16 waiting admitted");
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: "1".into(),
            id: slot.id().into(),
            method: "tools.invoke".into(),
            params: json!({}),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        calls.push(slot.submit(message).unwrap());
    }
    assert!(matches!(peer.reserve(BUDGET), Err(PeerError::Busy)));
    let mut running = Vec::new();
    for _ in 0..64 {
        running.push(receive(&mut worker).await);
    }
    assert!(timeout(Duration::from_millis(30), worker.receive(BUDGET))
        .await
        .is_err());
    drop(calls.remove(0));
    let cancelled = receive(&mut worker).await;
    assert!(matches!(cancelled, Message::Cancel { .. }));
    assert_eq!(id(&cancelled), id(&running[0]));
    assert!(
        matches!(peer.reserve(BUDGET), Err(PeerError::Busy)),
        "cancelled work retains total admission until its terminal reply"
    );
    assert!(
        timeout(Duration::from_millis(30), worker.receive(BUDGET))
            .await
            .is_err(),
        "a cancelled guest still owns its execution slot until it answers"
    );
    worker
        .send(&response(&id(&cancelled), Value::Null), BUDGET)
        .await
        .unwrap();
    let promoted = receive(&mut worker).await;
    assert!(matches!(promoted, Message::Request { .. }));
    assert_eq!(id(&promoted), "host-65");
    peer.close();
    drop(calls);
    timeout(BUDGET, task.join()).await.unwrap().unwrap();
}

#[tokio::test]
async fn sixty_four_broker_handlers_then_bounded_queue_and_busy() {
    let (host, stream) = tokio::io::duplex(256 * 1024);
    let (started_tx, mut started) = mpsc::channel(80);
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let permits = release.clone();
    let handler = broker(move |request| {
        let started = started_tx.clone();
        let release = permits.clone();
        Box::pin(async move {
            started.send(request.id).await.unwrap();
            let _permit = release.acquire().await.unwrap();
            Ok(Value::Null)
        })
    });
    let (peer, _events, task) = WorkerPeer::start(
        Channel::new(host, "1".into(), Sender::Worker).unwrap(),
        handler,
        PeerLimits::default(),
    )
    .unwrap();
    let mut worker = worker(stream);
    for index in 0..81 {
        worker
            .send(&request(&format!("b-{index}"), "state.get"), BUDGET)
            .await
            .unwrap();
    }
    for _ in 0..64 {
        timeout(BUDGET, started.recv()).await.unwrap().unwrap();
    }
    assert!(started.try_recv().is_err());
    let busy = receive(&mut worker).await;
    assert_eq!(id(&busy), "b-80");
    assert_eq!(error(busy), "BUSY");
    release.add_permits(1);
    for _ in 0..80 {
        assert_eq!(result(receive(&mut worker).await), Value::Null);
    }
    for index in 64..80 {
        assert_eq!(started.recv().await.unwrap(), format!("b-{index}"));
    }
    peer.close();
    timeout(BUDGET, task.join()).await.unwrap().unwrap();
}

#[tokio::test]
async fn waiting_calls_cancel_and_expire_without_entering_the_worker() {
    let (host, stream) = tokio::io::duplex(4096);
    let (peer, _events, task) = WorkerPeer::start(
        Channel::new(host, "1".into(), Sender::Worker).unwrap(),
        null_broker(),
        PeerLimits {
            pending_calls: 1,
            queued_calls: 2,
            ..PeerLimits::default()
        },
    )
    .unwrap();
    let submit = |budget| {
        let slot = peer.reserve(budget).unwrap();
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "tools.invoke".into(),
            params: json!({}),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        slot.submit(message).unwrap()
    };
    let first = submit(BUDGET);
    let mut worker = worker(stream);
    let running = receive(&mut worker).await;
    let cancelled = submit(BUDGET);
    let expired = submit(Duration::from_millis(30));
    drop(cancelled);
    assert_eq!(
        timeout(BUDGET, expired).await.unwrap().unwrap_err(),
        PeerError::Deadline
    );
    let next = submit(BUDGET);
    worker
        .send(&response(&id(&running), Value::Null), BUDGET)
        .await
        .unwrap();
    first.await.unwrap();
    let promoted = receive(&mut worker).await;
    assert_eq!(
        id(&promoted),
        "host-4",
        "neither cancelled nor timed-out queued work reaches the guest"
    );
    worker
        .send(&response(&id(&promoted), Value::Null), BUDGET)
        .await
        .unwrap();
    next.await.unwrap();
    peer.close();
    timeout(BUDGET, task.join()).await.unwrap().unwrap();
}

#[tokio::test]
async fn saturated_peer_rejects_queued_call_past_dispatch_deadline_while_dispatched_call_keeps_full_timeout(
) {
    let (host, stream) = tokio::io::duplex(4096);
    let (peer, _events, task) = WorkerPeer::start(
        Channel::new(host, "1".into(), Sender::Worker).unwrap(),
        null_broker(),
        PeerLimits {
            pending_calls: 1,
            queued_calls: 2,
            ..PeerLimits::default()
        },
    )
    .unwrap();
    let mut worker = worker(stream);

    // 1. Fill the sole pending slot so the next call queues behind it.
    let active = {
        let slot = peer.reserve(BUDGET).unwrap();
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "events.deliver".into(),
            params: json!({"occurrence_id": "active"}),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        slot.submit(message).unwrap()
    };
    let running = receive(&mut worker).await;

    // 2. Enqueue a call with a short dispatch deadline (40ms) but long handler timeout (BUDGET = 5s).
    let queued_expired = {
        let slot = peer
            .reserve(BUDGET)
            .unwrap()
            .with_dispatch_deadline(tokio::time::Instant::now() + Duration::from_millis(40));
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "events.deliver".into(),
            params: json!({"occurrence_id": "expired-in-queue"}),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        slot.submit(message).unwrap()
    };

    // Wait past the 40ms dispatch deadline while the peer remains saturated, then free the slot.
    tokio::time::sleep(Duration::from_millis(80)).await;
    worker
        .send(&response(&id(&running), Value::Null), BUDGET)
        .await
        .unwrap();
    active.await.unwrap();

    // Queued call MUST fail with DispatchExpired and NEVER reach the worker wire.
    assert_eq!(
        timeout(BUDGET, queued_expired).await.unwrap().unwrap_err(),
        PeerError::DispatchExpired
    );
    assert!(
        timeout(Duration::from_millis(40), worker.receive(BUDGET))
            .await
            .is_err(),
        "call expired in dispatch queue must never be written to the worker"
    );

    // 3. A call dispatched BEFORE its dispatch deadline keeps its full handler timeout even if
    //    handler execution runs past the dispatch deadline.
    let dispatched_in_time = {
        let slot = peer
            .reserve(BUDGET)
            .unwrap()
            .with_dispatch_deadline(tokio::time::Instant::now() + Duration::from_millis(80));
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "events.deliver".into(),
            params: json!({"occurrence_id": "dispatched-on-time"}),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        slot.submit(message).unwrap()
    };
    let received_on_time = receive(&mut worker).await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    worker
        .send(&response(&id(&received_on_time), Value::Null), BUDGET)
        .await
        .unwrap();
    dispatched_in_time.await.unwrap();

    // 4. Execution timeout and wire `deadline_ms` start at dispatch, not reservation:
    //    queue a call with a 180ms execution timeout behind a blocker that holds the
    //    slot for 140ms (within the 800ms dispatch deadline). The handler then takes
    //    100ms, completing ~240ms after reservation (> 180ms) yet within 180ms of
    //    dispatch, and MUST succeed with a dispatch-time wire `deadline_ms`.
    let blocker = {
        let slot = peer.reserve(BUDGET).unwrap();
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "events.deliver".into(),
            params: json!({"occurrence_id": "blocker-for-dispatch-budget"}),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        slot.submit(message).unwrap()
    };
    let blocker_req = receive(&mut worker).await;

    let execution_timeout = Duration::from_millis(180);
    let reserved_at = tokio::time::Instant::now();
    let (queued_budget_call, reserved_deadline_ms) = {
        let slot = peer
            .reserve(execution_timeout)
            .unwrap()
            .with_dispatch_deadline(reserved_at + Duration::from_millis(800));
        let reserved_deadline_ms = slot.deadline_ms();
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "events.deliver".into(),
            params: json!({"occurrence_id": "full-budget-from-dispatch"}),
            deadline_ms: reserved_deadline_ms,
            context: None,
        };
        (slot.submit(message).unwrap(), reserved_deadline_ms)
    };

    tokio::time::sleep(Duration::from_millis(140)).await;
    worker
        .send(&response(&id(&blocker_req), Value::Null), BUDGET)
        .await
        .unwrap();
    blocker.await.unwrap();

    let dispatched_req = receive(&mut worker).await;
    let wire_deadline_ms = match &dispatched_req {
        Message::Request { deadline_ms, .. } => *deadline_ms,
        other => panic!("expected request frame, got {other:?}"),
    };
    assert!(
        wire_deadline_ms >= reserved_deadline_ms + 100,
        "wire deadline_ms must be computed at dispatch ({wire_deadline_ms}) rather than reservation ({reserved_deadline_ms})"
    );

    // Finish handler after original reservation + execution_timeout (180ms),
    // yet well within execution_timeout measured from dispatch.
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert!(
        reserved_at.elapsed() > execution_timeout,
        "response must arrive after reservation_time + execution_timeout"
    );
    worker
        .send(&response(&id(&dispatched_req), Value::Null), BUDGET)
        .await
        .unwrap();
    timeout(BUDGET, queued_budget_call)
        .await
        .unwrap()
        .expect("full execution timeout must start at dispatch, not reservation");

    peer.close();
    timeout(BUDGET, task.join()).await.unwrap().unwrap();
}

struct WriteGate {
    blocked: std::sync::atomic::AtomicBool,
    seen_blocked: std::sync::atomic::AtomicBool,
    bytes_written: std::sync::atomic::AtomicUsize,
    waker: std::sync::Mutex<Option<std::task::Waker>>,
    hit: tokio::sync::Notify,
}

impl WriteGate {
    fn new(blocked: bool) -> Arc<Self> {
        Arc::new(Self {
            blocked: std::sync::atomic::AtomicBool::new(blocked),
            seen_blocked: std::sync::atomic::AtomicBool::new(false),
            bytes_written: std::sync::atomic::AtomicUsize::new(0),
            waker: std::sync::Mutex::new(None),
            hit: tokio::sync::Notify::new(),
        })
    }

    fn block(&self) {
        self.seen_blocked
            .store(false, std::sync::atomic::Ordering::Release);
        self.blocked
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn release(&self) {
        self.blocked
            .store(false, std::sync::atomic::Ordering::Release);
        if let Some(waker) = self.waker.lock().unwrap().take() {
            waker.wake();
        }
    }

    fn bytes_written(&self) -> usize {
        self.bytes_written
            .load(std::sync::atomic::Ordering::Acquire)
    }

    async fn wait_until_blocked(&self) {
        loop {
            let notified = self.hit.notified();
            if self.seen_blocked.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }
}

struct GatedDuplex {
    inner: DuplexStream,
    gate: Arc<WriteGate>,
}

impl tokio::io::AsyncRead for GatedDuplex {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for GatedDuplex {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.gate.blocked.load(std::sync::atomic::Ordering::Acquire) {
            *self.gate.waker.lock().unwrap() = Some(cx.waker().clone());
            // Re-check after storing waker to avoid lost wakeup if release raced.
            if self.gate.blocked.load(std::sync::atomic::Ordering::Acquire) {
                self.gate
                    .seen_blocked
                    .store(true, std::sync::atomic::Ordering::Release);
                self.gate.hit.notify_waiters();
                return std::task::Poll::Pending;
            }
        }
        let poll = std::pin::Pin::new(&mut self.inner).poll_write(cx, buf);
        if let std::task::Poll::Ready(Ok(n)) = poll {
            self.gate
                .bytes_written
                .fetch_add(n, std::sync::atomic::Ordering::AcqRel);
        }
        poll
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[tokio::test(start_paused = true)]
async fn blocked_transport_writer_drops_dispatch_expired_frame_without_writing_bytes() {
    let (host, stream) = tokio::io::duplex(4096);
    let gate = WriteGate::new(true);
    let gated = GatedDuplex {
        inner: host,
        gate: gate.clone(),
    };
    let (peer, _events, task) = WorkerPeer::start(
        Channel::new(gated, "1".into(), Sender::Worker).unwrap(),
        null_broker(),
        PeerLimits {
            pending_calls: 2,
            queued_calls: 2,
            queued_frames: 4,
            ..PeerLimits::default()
        },
    )
    .unwrap();
    let mut worker = worker(stream);

    // 1. The expiring request ITSELF is dequeued by the transport writer and
    //    blocks on its first write (`Pending` with zero bytes written).
    //    With Tokio time paused, waiting for `gate.wait_until_blocked()` cannot
    //    race with monotonic expiry under scheduler load.
    let blocked_self_expiring = {
        let slot = peer
            .reserve(BUDGET)
            .unwrap()
            .with_dispatch_deadline(tokio::time::Instant::now() + Duration::from_millis(40));
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "events.deliver".into(),
            params: json!({"occurrence_id": "expired-on-own-first-write"}),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        slot.submit(message).unwrap()
    };
    timeout(Duration::from_millis(20), gate.wait_until_blocked())
        .await
        .expect("writer must hit gate before dispatch_deadline");
    assert_eq!(
        gate.bytes_written(),
        0,
        "request blocked on first write must have written zero bytes"
    );

    // Advance the paused clock past `dispatch_deadline` while STILL blocked:
    // the caller receives DispatchExpired immediately with zero bytes written.
    tokio::time::advance(Duration::from_millis(45)).await;
    assert_eq!(
        timeout(BUDGET, blocked_self_expiring)
            .await
            .unwrap()
            .unwrap_err(),
        PeerError::DispatchExpired
    );
    assert_eq!(
        gate.bytes_written(),
        0,
        "expired request must never write any bytes to the stream"
    );

    // Release the gate and prove no partial bytes or Cancel reached the worker
    // and that a subsequent frame is cleanly framed on the same stream.
    gate.release();
    assert!(
        timeout(Duration::from_millis(40), worker.receive(BUDGET))
            .await
            .is_err(),
        "request expired while blocked at zero bytes must never reach worker"
    );
    let after_self_expire = {
        let slot = peer.reserve(BUDGET).unwrap();
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "events.deliver".into(),
            params: json!({"occurrence_id": "after-self-first-write-expire"}),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        slot.submit(message).unwrap()
    };
    let req2 = receive(&mut worker).await;
    assert_eq!(id(&req2), "host-2");
    worker
        .send(&response(&id(&req2), Value::Null), BUDGET)
        .await
        .unwrap();
    after_self_expire.await.unwrap();

    // 2. A request queued behind an earlier blocked frame expires under the
    //    paused clock without writing bytes while the earlier frame finishes cleanly.
    gate.block();
    let first = {
        let slot = peer.reserve(BUDGET).unwrap();
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "events.deliver".into(),
            params: json!({"occurrence_id": "writer-blocker"}),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        slot.submit(message).unwrap()
    };
    timeout(Duration::from_millis(20), gate.wait_until_blocked())
        .await
        .expect("writer must hit gate before dispatch_deadline");

    let expired_at_writer = {
        let slot = peer
            .reserve(BUDGET)
            .unwrap()
            .with_dispatch_deadline(tokio::time::Instant::now() + Duration::from_millis(40));
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "events.deliver".into(),
            params: json!({"occurrence_id": "expired-in-writer-queue"}),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        slot.submit(message).unwrap()
    };

    tokio::time::advance(Duration::from_millis(80)).await;
    gate.release();

    let req3 = receive(&mut worker).await;
    assert_eq!(id(&req3), "host-3");
    assert_eq!(
        timeout(BUDGET, expired_at_writer)
            .await
            .unwrap()
            .unwrap_err(),
        PeerError::DispatchExpired
    );
    assert!(
        timeout(Duration::from_millis(50), worker.receive(BUDGET))
            .await
            .is_err(),
        "dispatch-expired frame blocked behind writer must never reach worker"
    );

    worker
        .send(&response(&id(&req3), Value::Null), BUDGET)
        .await
        .unwrap();
    first.await.unwrap();

    let after = {
        let slot = peer.reserve(BUDGET).unwrap();
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "events.deliver".into(),
            params: json!({"occurrence_id": "after-writer-drop"}),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        slot.submit(message).unwrap()
    };
    let req5 = receive(&mut worker).await;
    assert_eq!(id(&req5), "host-5");
    worker
        .send(&response(&id(&req5), Value::Null), BUDGET)
        .await
        .unwrap();
    after.await.unwrap();

    peer.close();
    timeout(BUDGET, task.join()).await.unwrap().unwrap();
}

#[tokio::test]
async fn first_byte_admission_refreshes_wire_deadline_and_execution_budget() {
    let (host, stream) = tokio::io::duplex(4096);
    let gate = WriteGate::new(true);
    let gated = GatedDuplex {
        inner: host,
        gate: gate.clone(),
    };
    let (peer, _events, task) = WorkerPeer::start(
        Channel::new(gated, "1".into(), Sender::Worker).unwrap(),
        null_broker(),
        PeerLimits {
            pending_calls: 2,
            queued_calls: 2,
            queued_frames: 4,
            ..PeerLimits::default()
        },
    )
    .unwrap();
    let mut worker = worker(stream);

    // Wall-clock wire `deadline_ms` refresh test (separate from paused-clock expiry):
    // a request blocked on its own first write (`Pending`, zero bytes) that
    // unblocks before `dispatch_deadline` must start BOTH its wire `deadline_ms`
    // and peer `execution_timeout` from first-byte admission, not from reservation.
    let bytes_before_admit = gate.bytes_written();
    let execution_timeout = Duration::from_millis(180);
    let reserved_at = tokio::time::Instant::now();
    let (admitted_after_wait, reserved_deadline_ms) = {
        let slot = peer
            .reserve(execution_timeout)
            .unwrap()
            .with_dispatch_deadline(reserved_at + Duration::from_secs(2));
        let reserved_deadline_ms = slot.deadline_ms();
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "events.deliver".into(),
            params: json!({"occurrence_id": "full-budget-from-first-byte"}),
            deadline_ms: reserved_deadline_ms,
            context: None,
        };
        (slot.submit(message).unwrap(), reserved_deadline_ms)
    };
    timeout(BUDGET, gate.wait_until_blocked()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(140)).await;
    assert_eq!(
        gate.bytes_written(),
        bytes_before_admit,
        "zero bytes must be written while first-byte admission is pending"
    );
    gate.release();

    let req = receive(&mut worker).await;
    assert_eq!(id(&req), "host-1");
    let wire_deadline_ms = match &req {
        Message::Request { deadline_ms, .. } => *deadline_ms,
        other => panic!("expected request frame, got {other:?}"),
    };
    assert!(
        wire_deadline_ms >= reserved_deadline_ms + 100,
        "wire deadline_ms must be stamped at first-byte admission ({wire_deadline_ms}) rather than reservation ({reserved_deadline_ms})"
    );
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert!(
        reserved_at.elapsed() > execution_timeout,
        "handler reply must arrive after reservation/dequeue + execution_timeout"
    );
    worker
        .send(&response(&id(&req), Value::Null), BUDGET)
        .await
        .unwrap();
    timeout(BUDGET, admitted_after_wait)
        .await
        .unwrap()
        .expect("full execution_timeout must be measured from first-byte admission");

    peer.close();
    timeout(BUDGET, task.join()).await.unwrap().unwrap();
}

struct QueueProbe {
    started: mpsc::UnboundedSender<BrokerRequest>,
    stopped: std::sync::Mutex<Vec<(String, bool)>>,
    release: Arc<tokio::sync::Semaphore>,
}
impl Broker for QueueProbe {
    fn handle(&self, request: BrokerRequest) -> BrokerFuture {
        self.started.send(request).unwrap();
        let release = self.release.clone();
        Box::pin(async move {
            release.acquire().await.unwrap().forget();
            Ok(Value::Null)
        })
    }
    fn request_not_dispatched(&self, request: &BrokerRequest) {
        assert!(request.cancellation.is_cancelled());
        self.stopped.lock().unwrap().push((
            request.id.clone(),
            request.cancellation.cancelled_by_deadline(),
        ));
    }
}

#[tokio::test]
async fn broker_queue_cancellation_deadline_and_shutdown_never_start_effects() {
    let (host, stream) = tokio::io::duplex(4096);
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let probe = Arc::new(QueueProbe {
        started: started_tx,
        stopped: Default::default(),
        release: Arc::new(tokio::sync::Semaphore::new(0)),
    });
    let (peer, mut events, task) = WorkerPeer::start(
        Channel::new(host, "1".into(), Sender::Worker).unwrap(),
        probe.clone(),
        PeerLimits {
            broker_handlers: 1,
            queued_broker_requests: 2,
            ..PeerLimits::default()
        },
    )
    .unwrap();
    let mut worker = worker(stream);
    worker
        .send(&request("running", "state.transaction"), BUDGET)
        .await
        .unwrap();
    let running = timeout(BUDGET, started.recv()).await.unwrap().unwrap();
    worker
        .send(&request("cancel", "state.transaction"), BUDGET)
        .await
        .unwrap();
    let mut expiring = request("expire", "state.transaction");
    if let Message::Request { deadline_ms, .. } = &mut expiring {
        *deadline_ms = deadline() - 30_000 + 30;
    }
    worker.send(&expiring, BUDGET).await.unwrap();
    worker
        .send(
            &Message::Cancel {
                version: WIRE_VERSION,
                generation: "1".into(),
                id: "cancel".into(),
            },
            BUDGET,
        )
        .await
        .unwrap();
    assert_eq!(error(receive(&mut worker).await), "CANCELLED");
    assert_eq!(error(receive(&mut worker).await), "DEADLINE_EXCEEDED");
    assert_eq!(
        *probe.stopped.lock().unwrap(),
        [("cancel".into(), false), ("expire".into(), true)]
    );
    worker
        .send(&request("shutdown", "state.transaction"), BUDGET)
        .await
        .unwrap();
    worker
        .send(
            &Message::Event {
                version: WIRE_VERSION,
                generation: "1".into(),
                name: "worker.barrier".into(),
                data: Value::Null,
            },
            BUDGET,
        )
        .await
        .unwrap();
    events.recv().await.unwrap();
    peer.close();
    peer.closed().await;
    // Teardown holds real callback ownership even though queued work is discarded.
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(running.cancellation.is_cancelled());
    assert!(started.try_recv().is_err());
    assert_eq!(probe.stopped.lock().unwrap().last().unwrap().0, "shutdown");
    probe.release.add_permits(1);
    timeout(BUDGET, task.join()).await.unwrap().unwrap();
}
