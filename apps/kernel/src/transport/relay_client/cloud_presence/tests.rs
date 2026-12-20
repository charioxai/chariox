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
