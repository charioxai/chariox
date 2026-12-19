use tokio::sync::Notify;

use super::*;

#[derive(Default)]
struct FakeCloud {
    published: Mutex<Vec<bool>>,
    failures_left: Mutex<u32>,
    in_flight: Mutex<u32>,
    max_in_flight: Mutex<u32>,
    gate: Notify,
    gated: Mutex<bool>,
}

fn fake_publisher(cloud: Arc<FakeCloud>) -> CloudPresencePublisher {
    CloudPresencePublisher::start_with(move |online, _reason, _registration| {
        let cloud = Arc::clone(&cloud);
        async move {
            {
                let mut in_flight = cloud.in_flight.lock().unwrap();
                *in_flight += 1;
                let mut max = cloud.max_in_flight.lock().unwrap();
                *max = (*max).max(*in_flight);
            }
            if *cloud.gated.lock().unwrap() {
                cloud.gate.notified().await;
            }
            *cloud.in_flight.lock().unwrap() -= 1;
            let mut failures_left = cloud.failures_left.lock().unwrap();
            if *failures_left > 0 {
                *failures_left -= 1;
                return Err("cloud unreachable".to_string());
            }
            cloud.published.lock().unwrap().push(online);
            Ok(())
        }
    })
}

async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn failed_presence_publish_retries_within_seconds_without_a_new_heartbeat() {
    let cloud = Arc::new(FakeCloud::default());
    *cloud.failures_left.lock().unwrap() = 2;
    let publisher = fake_publisher(Arc::clone(&cloud));

    publisher.publish(true, "relay registration sent");
    settle().await;
    assert!(cloud.published.lock().unwrap().is_empty());

    tokio::time::sleep(Duration::from_millis(3_100)).await;
    settle().await;
    assert_eq!(*cloud.published.lock().unwrap(), vec![true]);
}

#[tokio::test(start_paused = true)]
async fn newest_presence_intent_wins_and_publishes_never_overlap() {
    let cloud = Arc::new(FakeCloud::default());
    *cloud.gated.lock().unwrap() = true;
    let publisher = fake_publisher(Arc::clone(&cloud));

    publisher.publish(false, "relay connect timed out");
    settle().await;
    publisher.publish(false, "relay connect timed out");
    publisher.publish(true, "relay registration sent");
    settle().await;
    *cloud.gated.lock().unwrap() = false;
    cloud.gate.notify_one();
    settle().await;

    assert_eq!(*cloud.published.lock().unwrap(), vec![false, true]);
    assert_eq!(*cloud.max_in_flight.lock().unwrap(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_newer_intent_replaces_a_failing_one_instead_of_waiting_for_its_retry() {
    let cloud = Arc::new(FakeCloud::default());
    *cloud.failures_left.lock().unwrap() = 1;
    let publisher = fake_publisher(Arc::clone(&cloud));

    publisher.publish(false, "relay connect timed out");
    settle().await;
    publisher.publish(true, "relay registration sent");
    settle().await;

    assert_eq!(*cloud.published.lock().unwrap(), vec![true]);
}

#[test]
fn presence_retry_delay_is_prompt_and_bounded() {
    assert_eq!(presence_retry_delay(0), Duration::from_secs(1));
    assert_eq!(presence_retry_delay(1), Duration::from_secs(2));
    assert_eq!(presence_retry_delay(2), Duration::from_secs(4));
    assert_eq!(presence_retry_delay(9), Duration::from_secs(5));
}

#[tokio::test(start_paused = true)]
async fn shutdown_drains_the_final_offline_intent_after_the_in_flight_publish() {
    let cloud = Arc::new(FakeCloud::default());
    *cloud.gated.lock().unwrap() = true;
    let publisher = fake_publisher(Arc::clone(&cloud));
    publisher.publish(true, "relay registration sent");
    settle().await;
    publisher.publish(false, "kernel shutting down");
    let finishing = tokio::spawn(publisher.finish());
    settle().await;
    assert!(
        !finishing.is_finished(),
        "shutdown must await the pending presence request"
    );
    *cloud.gated.lock().unwrap() = false;
    cloud.gate.notify_one();
    finishing.await.unwrap();
    assert_eq!(*cloud.published.lock().unwrap(), vec![true, false]);
    assert_eq!(*cloud.max_in_flight.lock().unwrap(), 1);
}

#[tokio::test(start_paused = true)]
async fn shutdown_attempts_the_final_intent_once_without_retrying_forever() {
    let cloud = Arc::new(FakeCloud::default());
    *cloud.failures_left.lock().unwrap() = 100;
    let publisher = fake_publisher(Arc::clone(&cloud));
    publisher.publish(false, "kernel shutting down");
    publisher.finish().await;
    assert_eq!(*cloud.failures_left.lock().unwrap(), 99);
}

#[tokio::test(start_paused = true)]
async fn shutdown_aborts_a_presence_request_that_never_finishes() {
    let cloud = Arc::new(FakeCloud::default());
    *cloud.gated.lock().unwrap() = true;
    let publisher = fake_publisher(cloud);
    publisher.publish(false, "kernel shutting down");
    let started = tokio::time::Instant::now();
    publisher.finish().await;
    assert_eq!(started.elapsed(), CLOUD_PRESENCE_SHUTDOWN_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn transient_offline_is_cancelled_when_relay_reconnects_within_grace_window() {
    let cloud = Arc::new(FakeCloud::default());
    let publisher = fake_publisher(Arc::clone(&cloud));

    publisher.publish_transient_offline("relay heartbeat timeout");
    tokio::time::sleep(CLOUD_PRESENCE_OFFLINE_GRACE - Duration::from_millis(500)).await;
    settle().await;
    assert!(
        cloud.published.lock().unwrap().is_empty(),
        "transient offline must not publish during the grace window"
    );

    publisher.publish(true, "relay registration accepted");
    settle().await;
    assert_eq!(
        *cloud.published.lock().unwrap(),
        vec![true],
        "fast reconnect must cancel the pending offline flap"
    );
}

#[tokio::test(start_paused = true)]
async fn transient_offline_publishes_after_grace_window_or_immediately_on_shutdown() {
    let cloud = Arc::new(FakeCloud::default());
    let publisher = fake_publisher(Arc::clone(&cloud));

    publisher.publish_transient_offline("relay stopped sending frames");
    tokio::time::sleep(CLOUD_PRESENCE_OFFLINE_GRACE + Duration::from_millis(10)).await;
    settle().await;
    assert_eq!(*cloud.published.lock().unwrap(), vec![false]);

    // Shutdown during the grace period must still flush offline immediately without waiting.
    let cloud2 = Arc::new(FakeCloud::default());
    let publisher2 = fake_publisher(Arc::clone(&cloud2));
    publisher2.publish_transient_offline("relay read failed or ended");
    settle().await;
    let started = tokio::time::Instant::now();
    publisher2.finish().await;
    assert_eq!(*cloud2.published.lock().unwrap(), vec![false]);
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "shutdown must flush offline without waiting out the grace window"
    );
}
