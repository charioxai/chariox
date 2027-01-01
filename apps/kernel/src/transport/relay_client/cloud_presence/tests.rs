// SPDX-License-Identifier: AGPL-3.0-only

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
    CloudPresencePublisher::start_with(move |intent, _registration| {
        let online = intent.online;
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
fn presence_retry_delay_is_prompt_when_online_and_backs_off_during_offline_outages() {
    assert_eq!(presence_retry_delay(0, true), Duration::from_secs(1));
    assert_eq!(presence_retry_delay(1, true), Duration::from_secs(2));
    assert_eq!(presence_retry_delay(2, true), Duration::from_secs(4));
    assert_eq!(presence_retry_delay(3, true), Duration::from_secs(5));
    assert_eq!(presence_retry_delay(9, true), Duration::from_secs(5));
    assert_eq!(presence_retry_delay(20, true), Duration::from_secs(5));

    assert_eq!(presence_retry_delay(0, false), Duration::from_secs(1));
    assert_eq!(presence_retry_delay(1, false), Duration::from_secs(2));
    assert_eq!(presence_retry_delay(2, false), Duration::from_secs(4));
    assert_eq!(presence_retry_delay(3, false), Duration::from_secs(8));
    assert_eq!(presence_retry_delay(6, false), Duration::from_secs(64));
    assert_eq!(presence_retry_delay(9, false), Duration::from_secs(300));
    assert_eq!(presence_retry_delay(20, false), Duration::from_secs(300));
}

#[tokio::test(start_paused = true)]
async fn prolonged_offline_outage_backs_off_and_recovers_immediately_on_new_intent() {
    let cloud = Arc::new(FakeCloud::default());
    *cloud.failures_left.lock().unwrap() = 50;
    let publisher = fake_publisher(Arc::clone(&cloud));

    publisher.publish(false, "relay socket disconnected");
    settle().await;
    // Advance 10 minutes while offline: exponential backoff (1, 2, 4, 8, 16, 32, 64, 128, 256, 300)
    // must keep attempts small instead of hammering every 5 seconds (~120 attempts).
    tokio::time::sleep(Duration::from_secs(600)).await;
    settle().await;
    let remaining = *cloud.failures_left.lock().unwrap();
    let attempts = 50 - remaining;
    assert!(
        attempts <= 12,
        "expected <= 12 offline presence attempts in 10 min, got {attempts}"
    );

    // Network returns: a new online intent must publish promptly without waiting for the 300 s sleep.
    *cloud.failures_left.lock().unwrap() = 0;
    publisher.publish(true, "relay registration sent");
    settle().await;
    assert_eq!(*cloud.published.lock().unwrap(), vec![true]);
}

#[tokio::test(start_paused = true)]
async fn online_presence_retries_stay_capped_at_five_seconds_instead_of_offline_backoff() {
    let cloud = Arc::new(FakeCloud::default());
    // 10 consecutive Cloud rejections on an online intent:
    // with the 5 s online cap (1, 2, 4, 5, 5, 5, 5, 5, 5, 5 = 42 s), the 11th attempt succeeds within 60 s.
    // With the 300 s offline backoff it would stall for > 13 minutes.
    *cloud.failures_left.lock().unwrap() = 10;
    let publisher = fake_publisher(Arc::clone(&cloud));

    publisher.publish(true, "relay registration sent");
    settle().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    settle().await;
    assert_eq!(
        *cloud.published.lock().unwrap(),
        vec![true],
        "online presence must keep the 5 s retry cap and recover within 60 s after 10 Cloud rejections"
    );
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
async fn direct_screens_keep_presence_fresh_until_the_last_session_ends() {
    let cloud = Arc::new(FakeCloud::default());
    let publisher = fake_publisher(Arc::clone(&cloud));
    publisher.publish(true, "relay connected");
    settle().await;
    let direct = publisher.direct();
    let first = direct.connected();
    let second = direct.connected();
    publisher.publish(false, "relay disconnected");
    settle().await;
    assert_eq!(*cloud.published.lock().unwrap(), vec![true, true]);
    drop(first);
    tokio::time::advance(super::super::CLOUD_RELAY_PRESENCE_REFRESH_INTERVAL).await;
    settle().await;
    assert_eq!(*cloud.published.lock().unwrap(), vec![true, true, true]);
    drop(second);
    settle().await;
    assert_eq!(
        *cloud.published.lock().unwrap(),
        vec![true, true, true, false]
    );
    assert_eq!(*cloud.max_in_flight.lock().unwrap(), 1);
}

#[tokio::test(start_paused = true)]
async fn direct_screens_do_not_outlive_shutdown_or_hide_a_restored_relay() {
    let cloud = Arc::new(FakeCloud::default());
    let publisher = fake_publisher(Arc::clone(&cloud));
    let direct = publisher.direct();
    let first = direct.connected();
    settle().await;
    publisher.publish(true, "relay connected");
    settle().await;
    drop(first);
    settle().await;
    assert_eq!(*cloud.published.lock().unwrap(), vec![true, true]);
    let second = direct.connected();
    publisher.publish(false, "relay disconnected");
    settle().await;
    publisher.finish().await;
    drop(second);
    assert_eq!(
        *cloud.published.lock().unwrap(),
        vec![true, true, true, false]
    );
}

#[tokio::test(start_paused = true)]
async fn direct_endpoint_advertises_before_the_first_screen_and_withdraws_on_stop() {
    let cloud = Arc::new(FakeCloud::default());
    let publisher = fake_publisher(Arc::clone(&cloud));
    let direct = publisher.direct();
    direct.advertise(Some(DirectScreenRoute {
        url: "https://desk.example/direct/v1/signal".into(),
        network: "lan".into(),
    }));
    publisher.publish(false, "relay unavailable");
    settle().await;
    assert_eq!(*cloud.published.lock().unwrap(), vec![true]);
    direct.advertise(None);
    settle().await;
    assert_eq!(*cloud.published.lock().unwrap(), vec![true, false]);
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
