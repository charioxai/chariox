//! A peer without work must not wake, and nothing may depend on it waking.
use super::*;

/// Times this thread went to sleep, which is once per wake. The tests below run
/// their peer on a current-thread runtime, so its wakes are this thread's.
#[cfg(target_os = "linux")]
fn sleeps() -> u64 {
    std::fs::read_to_string("/proc/thread-self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn submitted(slot: chariox_app_runtime::worker_peer::RequestSlot) -> (String, CallResponse) {
    let message = Message::Request {
        version: WIRE_VERSION,
        generation: slot.generation().into(),
        id: slot.id().into(),
        method: "tools.invoke".into(),
        params: json!({}),
        deadline_ms: slot.deadline_ms(),
        context: None,
    };
    (slot.id().to_string(), slot.submit(message).unwrap())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_peer_that_waits_does_not_wake_without_or_with_an_open_call() {
    let (host, stream) = tokio::io::duplex(4096);
    let (peer, _events, task) = WorkerPeer::start(
        Channel::new(host, "1".into(), Sender::Worker).unwrap(),
        null_broker(),
        PeerLimits::default(),
    )
    .unwrap();
    let mut worker = worker(stream);
    for open in [false, true] {
        let call = if open {
            let (_, call) = submitted(peer.reserve(Duration::from_secs(20)).unwrap());
            receive(&mut worker).await;
            Some(call)
        } else {
            None
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        let before = sleeps();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let woken = sleeps() - before;
        // A 10 ms tick makes about 100 of these; the test's own sleep makes one.
        assert!(woken < 10, "{woken} wakes in a second, call open: {open}");
        drop(call);
    }
    peer.close();
    timeout(BUDGET, task.join()).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_dropped_caller_is_noticed_at_once_while_nothing_else_happens() {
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
    let (first, running) = submitted(peer.reserve(Duration::from_secs(20)).unwrap());
    receive(&mut worker).await;
    let (_, queued) = submitted(peer.reserve(Duration::from_secs(20)).unwrap());
    let (_, last) = submitted(peer.reserve(Duration::from_secs(20)).unwrap());
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Both queue places are taken; one is free as soon as its caller is gone.
    assert!(matches!(peer.reserve(BUDGET), Err(PeerError::Busy)));
    drop(queued);
    timeout(BUDGET, async {
        while peer.reserve(BUDGET).is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("a queued call whose caller is gone keeps its place");
    drop(running);
    assert!(
        matches!(receive(&mut worker).await, Message::Cancel { id, .. } if id == first),
        "the worker hears that its caller is gone"
    );
    drop(last);
    peer.close();
    timeout(BUDGET, task.join()).await.unwrap().unwrap();
}

/// The writer starts the execution time of such a call without telling the
/// actor, so the actor must look again by itself.
#[tokio::test]
async fn a_call_sent_before_a_late_dispatch_deadline_still_ends_at_its_own_timeout() {
    let (host, stream) = tokio::io::duplex(4096);
    let (peer, _events, task) = WorkerPeer::start(
        Channel::new(host, "1".into(), Sender::Worker).unwrap(),
        null_broker(),
        PeerLimits::default(),
    )
    .unwrap();
    let mut worker = worker(stream);
    let started = tokio::time::Instant::now();
    let (sent, call) = submitted(
        peer.reserve(Duration::from_millis(200))
            .unwrap()
            .with_dispatch_deadline(started + Duration::from_secs(20)),
    );
    receive(&mut worker).await;
    assert_eq!(
        timeout(BUDGET, call).await.unwrap().unwrap_err(),
        PeerError::Deadline
    );
    assert!(started.elapsed() >= Duration::from_millis(200));
    assert!(matches!(receive(&mut worker).await, Message::Cancel { id, .. } if id == sent));
    peer.close();
    timeout(BUDGET, task.join()).await.unwrap().unwrap();
}
