// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 682: a grant of the kernel's owner lists and follows "Kernel presence" through the real
//! router and reads each change once; a grant of anyone else neither lists nor receives it.
use super::outside_agent_tests::{dispatch, refusal, wait};
use super::tests::router;
use super::*;
use crate::durable_state::workflow_notifications::tests::{cleanup, Fixture};
use crate::runtime::kernel_presence::{KernelPresenceSeen, ListedKernel};
#[allow(unused_imports)]
use crate::runtime::state::KernelRuntimeOwnedStateUpperTestExt as _;

/// A list of the owner's other kernels, with "studio" in it or not.
fn seen_list(studio: bool, at_ms: u64) -> KernelPresenceSeen {
    KernelPresenceSeen::List {
        kernels: studio
            .then(|| ListedKernel {
                kernel_id: "kernel-b".into(),
                machine_id: "machine-b".into(),
                name: Some("studio".into()),
                started_at_ms: None,
            })
            .into_iter()
            .collect(),
        at_ms,
        over_own_link: true,
    }
}

async fn presence_sources(
    router: &crate::runtime::router::CommandRouter,
    grant: &str,
) -> Vec<WorkflowNotificationSourceSummary> {
    match dispatch(
        router,
        grant,
        serde_json::json!({"ListNotificationSources":{}}),
    )
    .await
    .unwrap()
    {
        LocalDaemonResponse::NotificationSources { sources } => sources
            .into_iter()
            .filter(|source| source.kind == NotificationSourceKind::KernelPresence)
            .collect(),
        other => panic!("expected notification sources, got {other:?}"),
    }
}

#[tokio::test]
async fn the_owners_grant_follows_kernel_presence_and_reads_each_change_once() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = kernel.insert_access_grant_for_test(&f.session);
    let home = kernel.owned.config_projection.snapshot().daemon_id;

    let sources = presence_sources(&router, &grant).await;
    assert_eq!(sources.len(), 1, "one source for the owner's kernels");
    assert_eq!(sources[0].display_name, "Kernel presence");
    assert_eq!(sources[0].kernel_id, home);
    assert!(sources[0].available);

    // It is followed before any change happened.
    let LocalDaemonResponse::EventSubscription { subscription } = dispatch(
        &router,
        &grant,
        serde_json::json!({"SubscribeEvents":{"targets":[],"sources":[sources[0].source_id]}}),
    )
    .await
    .unwrap() else {
        panic!("expected a subscription")
    };
    assert_eq!(subscription.sources.len(), 1);
    assert_eq!(
        subscription.sources[0].kind,
        NotificationSourceKind::KernelPresence
    );
    assert!(subscription.sources[0].available);

    // The same state seen twice is one occurrence; the next state is another. Seen after the
    // follow began.
    let t = crate::session::unix_epoch_ms();
    for seen in [
        seen_list(true, t + 10),
        seen_list(false, t + 20),
        seen_list(false, t + 30),
        seen_list(true, t + 40),
    ] {
        kernel.owned.record_kernel_presence(&seen).unwrap();
    }
    kernel.owned.route_workflow_notifications();
    let events = wait(&router, &grant, 0).await;
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0].summary, "studio went offline");
    assert_eq!(events[0].at_ms, t + 20);
    assert_eq!(events[1].summary, "studio is back online");
    let OutsideEventValue::Notification {
        source_id,
        source_kind,
        occurrence_id,
        output,
        ..
    } = &events[0].value
    else {
        panic!("expected a notification, got {:?}", events[0].value)
    };
    assert_eq!(source_id, &sources[0].source_id);
    assert_eq!(*source_kind, NotificationSourceKind::KernelPresence);
    assert_eq!(occurrence_id, &format!("kernel-b:offline:{}", t + 10));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(output.message()).unwrap(),
        serde_json::json!({
            "title": "studio went offline",
            "event": "offline",
            "kernel_id": "kernel-b",
            "kernel_name": "studio",
            "at_ms": t + 20,
            "since_ms": t + 10,
        })
    );

    // Delivery is once per occurrence: seeing it again and another pass append nothing.
    kernel
        .owned
        .record_kernel_presence(&seen_list(true, t + 50))
        .unwrap();
    kernel.owned.route_workflow_notifications();
    let LocalDaemonResponse::EventsListed { events: again, .. } = dispatch(
        &router,
        &grant,
        serde_json::json!({"ListEvents":{"since":0}}),
    )
    .await
    .unwrap() else {
        panic!("expected events")
    };
    assert_eq!(again.len(), 2);
    drop((router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn another_owners_grant_neither_lists_nor_receives_kernel_presence() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let owner = kernel.insert_access_grant_for_test(&f.session);
    let holder = crate::runtime::kernel_access::process::inspect(std::process::id())
        .unwrap()
        .0;
    let stranger = kernel.insert_access_grant_held_by_for_test(holder, "stranger");

    // The owner's listing registers the source; the stranger's listing offers none and makes none.
    let owned = presence_sources(&router, &owner).await;
    assert_eq!(owned.len(), 1);
    assert!(presence_sources(&router, &stranger).await.is_empty());
    assert!(kernel
        .owned
        .durable_state_store
        .notification_inventory("stranger")
        .unwrap()
        .0
        .iter()
        .all(|source| source.kind != NotificationSourceKind::KernelPresence));

    // Naming the owner's source by its id is refused like a source that does not exist.
    assert_eq!(
        refusal(
            dispatch(
                &router,
                &stranger,
                serde_json::json!({"SubscribeEvents":{"targets":[],"sources":[owned[0].source_id]}}),
            )
            .await
        ),
        "source not available"
    );
    assert!(kernel
        .followed_notification_sources(&stranger)
        .unwrap()
        .is_empty());

    dispatch(
        &router,
        &owner,
        serde_json::json!({"SubscribeEvents":{"targets":[],"sources":[owned[0].source_id]}}),
    )
    .await
    .unwrap();
    let t = crate::session::unix_epoch_ms();
    for seen in [seen_list(true, t + 10), seen_list(false, t + 20)] {
        kernel.owned.record_kernel_presence(&seen).unwrap();
    }
    kernel.owned.route_workflow_notifications();
    assert_eq!(wait(&router, &owner, 0).await.len(), 1);
    // The stranger's inbox, if it has one, holds nothing.
    let held = kernel.outside_store().outside_list(&stranger, None, 16);
    assert!(
        !matches!(&held, Ok(Ok(batch)) if !batch.events.is_empty()),
        "the stranger received {held:?}"
    );
    drop((router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn another_kernel_neither_lists_nor_follows_this_kernels_presence_source() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = kernel.insert_access_grant_for_test(&f.session);
    let local = presence_sources(&router, &grant).await;
    assert_eq!(local.len(), 1);

    let crate::transport::relay_peer::RelayPeerResponse::WorkflowNotificationSources {
        sources,
        ..
    } = kernel
        .receive_workflow_notification_peer(
            "kernel-b",
            "local",
            crate::transport::relay_peer::RelayPeerRequest::ListWorkflowNotificationSources {
                protocol_version: super::super::workflow_notification_peers::VERSION,
            },
        )
        .unwrap()
    else {
        panic!("expected the peer's source list")
    };
    assert!(
        sources
            .iter()
            .all(|source| source.kind != NotificationSourceKind::KernelPresence),
        "{sources:?}"
    );
    drop((router, kernel));
    cleanup(f);
}

/// A grant of the owner that follows the kernel's presence source.
async fn following_grant(router: &crate::runtime::router::CommandRouter, f: &Fixture) -> String {
    let grant = router
        .runtime_state()
        .insert_access_grant_for_test(&f.session);
    let sources = presence_sources(router, &grant).await;
    dispatch(
        router,
        &grant,
        serde_json::json!({"SubscribeEvents":{"targets":[],"sources":[sources[0].source_id]}}),
    )
    .await
    .unwrap();
    grant
}

/// Requests the durable writer took so far. Each thing the follower sees is one, whether it
/// changes what was told or not.
fn writes(kernel: &KernelRuntimeState) -> u64 {
    kernel.owned.durable_state_store.writer_requests_received()
}

/// Waits until `done` holds. The follower runs on this test's thread whenever the test waits, and
/// finishes the pass it began before the test runs again.
async fn until(done: impl Fn() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the follower got there");
}

/// The presence events in the grant's inbox, in order, once `count` of them were delivered. What
/// the follower records keeps the order it saw, so an exact list also shows nothing else came
/// before the last one.
async fn delivered(
    router: &crate::runtime::router::CommandRouter,
    grant: &str,
    count: usize,
) -> Vec<(String, serde_json::Value)> {
    let read = async {
        loop {
            router.runtime_state().owned.route_workflow_notifications();
            let LocalDaemonResponse::EventsListed { events, .. } =
                dispatch(router, grant, serde_json::json!({"ListEvents":{"since":0}}))
                    .await
                    .unwrap()
            else {
                panic!("expected events")
            };
            if events.len() >= count {
                return events;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), read)
        .await
        .unwrap_or_else(|_| panic!("{count} presence events were not delivered"))
        .into_iter()
        .map(|event| match event.value {
            OutsideEventValue::Notification { output, .. } => {
                let message: serde_json::Value = serde_json::from_str(output.message()).unwrap();
                (message["event"].as_str().unwrap().to_owned(), message)
            }
            other => panic!("expected a notification, got {other:?}"),
        })
        .collect()
}

fn names(events: &[(String, serde_json::Value)]) -> Vec<&str> {
    events.iter().map(|(event, _)| event.as_str()).collect()
}

async fn set_relay_link(kernel: &KernelRuntimeState, connected: bool) {
    let mut relay = kernel.owned.relay_state().write().await;
    if connected {
        let (sender, _wire, _bulk) =
            crate::transport::relay_client::RelayOutgoingSender::channel(4);
        relay.test_set_connected_sender(sender, "wss://relay.example.test");
    } else {
        relay.test_mark_disconnected();
    }
}

#[tokio::test]
async fn losing_the_relay_link_is_told_once_and_its_return_once() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let home = kernel.owned.config_projection.snapshot().daemon_id;
    let grant = following_grant(&router, &f).await;
    // The follower reads the relay client's own connection state, as the running kernel does.
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);

    // A kernel that was never connected has lost nothing, and its first connection restores nothing.
    set_relay_link(&kernel, false).await;
    let before = writes(&kernel);
    set_relay_link(&kernel, true).await;
    until(|| writes(&kernel) > before).await;

    // The connector marks the link down on every failed attempt: one loss is one record.
    set_relay_link(&kernel, false).await;
    let before = writes(&kernel);
    until(|| writes(&kernel) > before).await;
    for _ in 0..2 {
        set_relay_link(&kernel, false).await;
    }
    let events = delivered(&router, &grant, 1).await;
    assert_eq!(names(&events), ["relay_link_lost"]);
    assert_eq!(events[0].1["kernel_id"], home);
    assert_eq!(events[0].1["since_ms"], events[0].1["at_ms"]);

    set_relay_link(&kernel, true).await;
    let events = delivered(&router, &grant, 2).await;
    assert_eq!(names(&events), ["relay_link_lost", "relay_link_restored"]);

    // The next loss is a new one.
    set_relay_link(&kernel, false).await;
    let events = delivered(&router, &grant, 3).await;
    assert_eq!(
        names(&events),
        ["relay_link_lost", "relay_link_restored", "relay_link_lost"]
    );
    drop((follower, router, kernel));
    cleanup(f);
}

fn listed_kernel(id: &str, name: &str) -> chariox_relay::protocol::RelayKernelPresence {
    chariox_relay::protocol::RelayKernelPresence {
        kernel_id: id.into(),
        machine_id: format!("machine-{id}"),
        machine_alias: None,
        relay_alias: Some(name.into()),
        kernel_alias: None,
        available_providers: Vec::new(),
        provider_accounts: Vec::new(),
        capabilities: Vec::new(),
        accepting_remote_leases: false,
        leased_agent_count: 0,
        local_session_count: 0,
        public_key: "key".into(),
        local_protocol: None,
        kernel_started_at_ms: None,
    }
}

/// The kernels of the events, in order, with what happened to each.
fn told(events: &[(String, serde_json::Value)]) -> Vec<(&str, &str)> {
    events
        .iter()
        .map(|(event, message)| {
            (
                event.as_str(),
                message["kernel_name"].as_str().unwrap_or("this kernel"),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_kernel_that_leaves_the_owners_list_is_told_offline_and_online_when_it_returns() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = following_grant(&router, &f).await;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    let projection = kernel.owned.notification_inventory_projection.clone();
    let (studio, laptop) = (
        listed_kernel("kernel-b", "studio"),
        listed_kernel("kernel-c", "laptop"),
    );
    let list = |kernels: &[&chariox_relay::protocol::RelayKernelPresence]| {
        projection.update(
            Default::default(),
            kernels.iter().map(|kernel| (*kernel).clone()).collect(),
        )
    };

    // Kernels no list held before join silently.
    list(&[&studio, &laptop]);
    list(&[&laptop]);
    let events = delivered(&router, &grant, 1).await;
    assert_eq!(told(&events), [("offline", "studio")]);
    assert_eq!(events[0].1["kernel_id"], "kernel-b");
    assert!(events[0].1["since_ms"].as_u64().unwrap() <= events[0].1["at_ms"].as_u64().unwrap());
    // It stays away: nothing more is told, so its return is the next record.
    list(&[&laptop]);
    list(&[&studio, &laptop]);
    assert_eq!(
        told(&delivered(&router, &grant, 2).await),
        [("offline", "studio"), ("online", "studio")]
    );
    drop((follower, router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn a_kernel_that_returns_after_this_kernel_restarted_is_told_online() {
    let mut f = Fixture::new();
    let (studio, laptop) = (
        listed_kernel("kernel-b", "studio"),
        listed_kernel("kernel-c", "laptop"),
    );
    let list = |router: &crate::runtime::router::CommandRouter,
                kernels: &[&chariox_relay::protocol::RelayKernelPresence]| {
        router
            .runtime_state()
            .owned
            .notification_inventory_projection
            .update(
                Default::default(),
                kernels.iter().map(|kernel| (*kernel).clone()).collect(),
            )
    };
    {
        let router = router(&mut f);
        let kernel = router.runtime_state();
        let grant = following_grant(&router, &f).await;
        let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
        list(&router, &[&studio, &laptop]);
        list(&router, &[&laptop]);
        assert_eq!(
            told(&delivered(&router, &grant, 1).await),
            [("offline", "studio")]
        );
        drop((follower, router, kernel));
    }
    // This kernel starts again on the same state; its first list is compared with what was told.
    let router = super::tests::restarted_router(&mut f).await;
    let kernel = router.runtime_state();
    let grant = following_grant(&router, &f).await;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    list(&router, &[&studio, &laptop]);
    assert_eq!(
        told(&delivered(&router, &grant, 1).await),
        [("online", "studio")]
    );
    drop((follower, router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn a_change_whose_write_failed_is_recorded_at_the_next_change() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = following_grant(&router, &f).await;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    let before = writes(&kernel);
    set_relay_link(&kernel, true).await;
    until(|| writes(&kernel) > before).await;
    // The writer fails the next record: what it would compare with is not there.
    let db = rusqlite::Connection::open(kernel.owned.durable_state_store.path()).unwrap();
    db.execute_batch("ALTER TABLE workflow_notification_kernel_presence RENAME TO held_aside")
        .unwrap();
    let before = writes(&kernel);
    set_relay_link(&kernel, false).await;
    until(|| writes(&kernel) > before).await;
    db.execute_batch("ALTER TABLE held_aside RENAME TO workflow_notification_kernel_presence")
        .unwrap();
    // The next thing seen, here a list, finds the loss still untold.
    kernel.owned.notification_inventory_projection.update(
        Default::default(),
        vec![listed_kernel("kernel-b", "studio")],
    );
    assert_eq!(
        told(&delivered(&router, &grant, 1).await),
        [("relay_link_lost", "this kernel")]
    );
    drop((follower, router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn while_its_own_link_is_down_the_kernel_tells_that_once_and_no_other_kernel_offline() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = following_grant(&router, &f).await;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    let projection = kernel.owned.notification_inventory_projection.clone();
    let (studio, laptop) = (
        listed_kernel("kernel-b", "studio"),
        listed_kernel("kernel-c", "laptop"),
    );
    let before = writes(&kernel);
    set_relay_link(&kernel, true).await;
    until(|| writes(&kernel) > before).await;
    projection.update(Default::default(), vec![studio.clone(), laptop.clone()]);

    // The link drops: the connector shows the remembered machines, with no live kernel; that
    // is no list, so no kernel is told offline.
    set_relay_link(&kernel, false).await;
    projection.retain_remembered(Default::default());
    assert_eq!(
        told(&delivered(&router, &grant, 1).await),
        [("relay_link_lost", "this kernel")]
    );

    // Back: the lists are compared with the last one before the loss, so the kernel that really
    // went away meanwhile is told once and the one still there not at all. The first list may
    // come before the others registered again, so the absence is told by the next one.
    set_relay_link(&kernel, true).await;
    projection.relay_link_up();
    projection.update(Default::default(), vec![studio.clone()]);
    projection.update(Default::default(), vec![studio.clone()]);
    assert_eq!(
        told(&delivered(&router, &grant, 3).await),
        [
            ("relay_link_lost", "this kernel"),
            ("relay_link_restored", "this kernel"),
            ("offline", "laptop"),
        ]
    );
    drop((follower, router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn the_machine_list_is_kept_fresh_exactly_while_kernel_presence_is_followed() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let projection = kernel.owned.notification_inventory_projection.clone();
    assert!(!projection.watched(), "nobody follows the list yet");

    let grant = following_grant(&router, &f).await;
    assert!(
        projection.watched(),
        "a follower's changes come from the list's refreshes"
    );
    let source = presence_sources(&router, &grant).await.remove(0).source_id;
    dispatch(
        &router,
        &grant,
        serde_json::json!({"UnsubscribeEvents":{"sources":[source]}}),
    )
    .await
    .unwrap();
    assert!(!projection.watched(), "the last follower left");

    // A grant that ends takes its follow, and the watch, with it.
    let grant = following_grant(&router, &f).await;
    assert!(projection.watched());
    kernel.retire_notification_grants(Some(grant.as_str()));
    assert!(!projection.watched());

    // A follow that ended without telling is noticed by the next pass of the list.
    let grant = following_grant(&router, &f).await;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    let (_, subscriptions, _) = kernel
        .owned
        .durable_state_store
        .notification_inventory("local")
        .unwrap();
    for subscription in subscriptions
        .into_iter()
        .filter(|subscription| subscription.endpoint_id == grant)
    {
        kernel
            .owned
            .durable_state_store
            .notify(NotificationOperation::Detach {
                subscription_id: subscription.subscription_id,
                owner: "local".into(),
                kernel: subscription.target_kernel_id,
            })
            .unwrap();
    }
    assert!(projection.watched(), "nothing told the kernel yet");
    projection.update(Default::default(), Vec::new());
    until(|| !projection.watched()).await;
    drop((follower, router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn a_kernel_listed_as_a_new_process_is_told_restarted_once() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = following_grant(&router, &f).await;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    let projection = kernel.owned.notification_inventory_projection.clone();
    let studio = |started_at_ms: u64| {
        let mut studio = listed_kernel("kernel-b", "studio");
        studio.kernel_started_at_ms = Some(started_at_ms);
        studio
    };

    projection.update(Default::default(), vec![studio(100)]);
    // The next list holds the same kernel under a later start: it was replaced in between.
    projection.update(Default::default(), vec![studio(200)]);
    projection.update(Default::default(), vec![studio(200)]);
    let events = delivered(&router, &grant, 1).await;
    assert_eq!(told(&events), [("restarted", "studio")], "{events:?}");
    assert_eq!(events[0].1["since_ms"], 200);
    drop((follower, router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn the_wedge_watchdog_tells_degraded_once_and_recovered_once_from_its_own_thread() {
    use crate::runtime::kernel_wedge_watchdog::{tick, DegradedPresence};
    use base64::Engine as _;
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let home = kernel.owned.config_projection.snapshot().daemon_id;
    let grant = following_grant(&router, &f).await;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    // A relay token that lasts one second: one hold of the kernel past it is a wedge.
    let mut config = kernel.owned.config_projection.snapshot();
    config.relay_token = Some(format!(
        "header.{}.signature",
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&serde_json::json!({"iat": 1_000, "exp": 1_001})).unwrap())
    ));
    kernel.owned.config_projection.update(config);
    let mut degraded = DegradedPresence::default();
    // Ticks of the watchdog on a thread of its own, with nothing that would start the kernel
    // again: the runtime of this test does not run meanwhile.
    let ticks = |degraded: &mut DegradedPresence| {
        std::thread::scope(|watchdog| {
            watchdog
                .spawn(|| {
                    for _ in 0..3 {
                        tick(&router, || None, degraded);
                    }
                })
                .join()
                .unwrap()
        })
    };

    let hold = crate::runtime::app_lock::mark_holder("a test that holds the kernel");
    let held_from = crate::session::unix_epoch_ms();
    // The hold has to outlast the token: that takes the token's second.
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    ticks(&mut degraded);
    drop(hold);
    let events = delivered(&router, &grant, 1).await;
    assert_eq!(told(&events), [("degraded", "this kernel")]);
    assert_eq!(events[0].1["kernel_id"], home);
    let since = events[0].1["since_ms"].as_u64().unwrap();
    assert!(
        (held_from.saturating_sub(100)..held_from + 100).contains(&since),
        "{since}"
    );

    // The hold ended: told once however many ticks see it.
    ticks(&mut degraded);
    assert_eq!(
        told(&delivered(&router, &grant, 2).await),
        [("degraded", "this kernel"), ("recovered", "this kernel")]
    );
    drop((follower, router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn a_presence_source_nobody_follows_gets_no_record() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = kernel.insert_access_grant_for_test(&f.session);
    // Listed, so registered, and not followed.
    let source = presence_sources(&router, &grant).await.remove(0).source_id;
    let db = rusqlite::Connection::open(kernel.owned.durable_state_store.path()).unwrap();
    let records = || -> i64 {
        db.query_row(
            "SELECT COUNT(*) FROM workflow_notification_occurrences WHERE source_id=?1",
            [&source],
            |row| row.get(0),
        )
        .unwrap()
    };
    let t = crate::session::unix_epoch_ms();
    for seen in [seen_list(true, t + 10), seen_list(false, t + 20)] {
        kernel.owned.record_kernel_presence(&seen).unwrap();
    }
    assert_eq!(records(), 0);

    // Followed, its next change is recorded.
    dispatch(
        &router,
        &grant,
        serde_json::json!({"SubscribeEvents":{"targets":[],"sources":[source]}}),
    )
    .await
    .unwrap();
    kernel
        .owned
        .record_kernel_presence(&seen_list(true, t + 30))
        .unwrap();
    assert_eq!(records(), 1);
    drop((router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn kernels_listed_for_one_enrolled_account_are_not_told_after_another_enrolls() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = following_grant(&router, &f).await;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    let projection = kernel.owned.notification_inventory_projection.clone();
    let before = writes(&kernel);
    projection.update(
        Default::default(),
        vec![listed_kernel("kernel-b", "studio")],
    );
    until(|| writes(&kernel) > before).await;

    // The kernel is enrolled with another account: its list holds that account's kernels.
    let mut config = kernel.owned.config_projection.snapshot();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "owner-b".into(),
        ..Default::default()
    });
    kernel.owned.config_projection.update(config);
    projection.update(
        Default::default(),
        vec![listed_kernel("kernel-c", "laptop")],
    );
    projection.update(Default::default(), Vec::new());
    assert_eq!(
        told(&delivered(&router, &grant, 1).await),
        [("offline", "laptop")]
    );
    drop((follower, router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn a_kernel_not_listed_again_yet_after_this_kernels_link_returned_is_not_told_offline() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = following_grant(&router, &f).await;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    let projection = kernel.owned.notification_inventory_projection.clone();
    let (studio, laptop) = (
        listed_kernel("kernel-b", "studio"),
        listed_kernel("kernel-c", "laptop"),
    );
    projection.update(Default::default(), vec![studio.clone(), laptop.clone()]);
    // The relay restarted: this kernel's link went and came back, and its first list came
    // before laptop registered again.
    projection.retain_remembered(Default::default());
    projection.relay_link_up();
    projection.update(Default::default(), vec![studio.clone()]);
    projection.update(Default::default(), vec![studio.clone(), laptop.clone()]);
    // Nothing was told about laptop; studio leaving afterwards is the first record.
    projection.update(Default::default(), vec![laptop.clone()]);
    assert_eq!(
        told(&delivered(&router, &grant, 1).await),
        [("offline", "studio")]
    );
    drop((follower, router, kernel));
    cleanup(f);
}

/// The titles of the person's Inbox notices once `wanted` holds for them.
async fn inbox_titles(
    router: &crate::runtime::router::CommandRouter,
    wanted: impl Fn(&[String]) -> bool,
) -> Vec<String> {
    let read = async {
        loop {
            let request = LocalDaemonRequest::GetPersonInbox(crate::local::GetPersonInboxRequest);
            let command = crate::runtime::command::KernelCommand::from_local_request(
                "inbox", None, None, &request,
            );
            let LocalDaemonResponse::PersonInbox { cards, .. } =
                router.dispatch(command, request).await.unwrap()
            else {
                panic!("expected the Inbox")
            };
            let titles = cards
                .into_iter()
                .filter_map(|card| match card.body {
                    crate::local::PersonInboxCardBody::Notice(notice) => Some(notice.title),
                    _ => None,
                })
                .collect::<Vec<_>>();
            if wanted(&titles) {
                return titles;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), read)
        .await
        .expect("the Inbox shows it")
}

#[tokio::test]
async fn a_card_raised_while_followed_keeps_the_list_fresh_until_it_clears() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = following_grant(&router, &f).await;
    let source = presence_sources(&router, &grant).await.remove(0).source_id;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    let projection = kernel.owned.notification_inventory_projection.clone();
    let studio = listed_kernel("kernel-b", "studio");
    projection.update(Default::default(), vec![studio.clone()]);
    projection.update(Default::default(), Vec::new());
    assert_eq!(
        inbox_titles(&router, |titles| !titles.is_empty()).await,
        ["studio is offline"]
    );

    // The follower leaves; the card it saw raised still stands, so the list stays fresh.
    dispatch(
        &router,
        &grant,
        serde_json::json!({"UnsubscribeEvents":{"sources":[source]}}),
    )
    .await
    .unwrap();
    assert!(
        projection.watched(),
        "a standing card keeps the list it is cleared by fresh"
    );
    // The list's next refresh holds the kernel again: the card goes, and the watch with it.
    projection.update(Default::default(), vec![studio.clone()]);
    inbox_titles(&router, <[String]>::is_empty).await;
    until(|| !projection.watched()).await;

    // Followed by nobody, a kernel that leaves raises no card.
    let before = writes(&kernel);
    projection.update(Default::default(), Vec::new());
    until(|| writes(&kernel) > before).await;
    assert!(inbox_titles(&router, |_| true).await.is_empty());
    drop((follower, router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn a_list_asked_over_a_socket_of_its_own_while_the_link_is_down_tells_no_absence() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = following_grant(&router, &f).await;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    let projection = kernel.owned.notification_inventory_projection.clone();
    let (studio, laptop) = (
        listed_kernel("kernel-b", "studio"),
        listed_kernel("kernel-c", "laptop"),
    );
    projection.relay_link_up();
    projection.update(Default::default(), vec![studio.clone(), laptop.clone()]);
    // The relay restarts. While this kernel's link is down a listing of its sources asks over
    // a socket of its own, before laptop registered again.
    projection.retain_remembered(Default::default());
    projection.update(Default::default(), vec![studio.clone()]);
    // The link is back; its first list also comes before laptop registered again.
    projection.relay_link_up();
    projection.update(Default::default(), vec![studio.clone()]);
    projection.update(Default::default(), vec![studio.clone(), laptop.clone()]);
    // Nothing was told about laptop; studio leaving afterwards is the first record.
    projection.update(Default::default(), vec![laptop]);
    assert_eq!(
        told(&delivered(&router, &grant, 1).await),
        [("offline", "studio")]
    );
    drop((follower, router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn a_kernel_that_stops_does_not_tell_its_relay_link_lost() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = following_grant(&router, &f).await;
    let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
    let before = writes(&kernel);
    set_relay_link(&kernel, true).await;
    until(|| writes(&kernel) > before).await;
    // The kernel begins to stop, then its connector closes the link.
    crate::shutdown::stop_begins_on_this_thread();
    set_relay_link(&kernel, false).await;
    // What is still told before the follower goes comes first: no loss before it.
    let projection = kernel.owned.notification_inventory_projection.clone();
    projection.update(
        Default::default(),
        vec![listed_kernel("kernel-b", "studio")],
    );
    projection.update(Default::default(), Vec::new());
    assert_eq!(
        told(&delivered(&router, &grant, 1).await),
        [("offline", "studio")]
    );
    drop((follower, router, kernel));
    cleanup(f);
}

#[test]
fn row_2078_follower_clears_presence_on_cloud_sign_out_without_false_link_loss_or_online_on_re_sign_in(
) {
    crate::test_support::isolated_env_test!();
    let _env_guard = crate::env_lock::lock();
    let home = crate::test_support::TestTempDir::new("row2078-follower-home");
    std::env::set_var("CHARIOX_HOME", home.path());

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut f = Fixture::new();
        let router = router(&mut f);
        let kernel = router.runtime_state();
        let profile = crate::config::PersistedCloudRelayProfile {
            api_url: "http://127.0.0.1:1".into(),
            relay_url: "wss://relay.example.test".into(),
            account_id: "account-2078-f".into(),
            user_id: "person-2078-f".into(),
            realm_id: "realm-2078-f".into(),
            machine_id: Some(kernel.owned.config_projection.snapshot().host_machine_id),
            kernel_id: Some(kernel.owned.config_projection.snapshot().daemon_id),
            kernel_credential: Some("synthetic-grant-2078-f".into()),
            ..Default::default()
        };
        kernel
            .configure_relay_with_cloud_profile(
                Some("wss://relay.example.test".into()),
                Some("synthetic-token-2078-f".into()),
                Some(profile.clone()),
                false,
            )
            .await
            .unwrap();

        let grant = kernel.insert_access_grant_for_test(&f.session);
        let dispatch_owner = |req: serde_json::Value| {
            let router = router.clone();
            let grant = grant.clone();
            async move {
                let request: LocalDaemonRequest = serde_json::from_value(req).unwrap();
                let mut command = crate::runtime::command::KernelCommand::from_local_request(
                    format!("outside-row2078-{:016x}", rand::random::<u64>()),
                    None,
                    None,
                    &request,
                );
                command.caller.caller_id = grant;
                command.caller.connection_class =
                    Some(crate::local::KernelConnectionClass::ExternalAgent);
                command.caller.user_id = Some("person-2078-f".into());
                router.dispatch(command, request).await
            }
        };
        let LocalDaemonResponse::NotificationSources { sources } =
            dispatch_owner(serde_json::json!({"ListNotificationSources":{}}))
                .await
                .unwrap()
        else {
            panic!("expected notification sources");
        };
        let source_id = sources
            .into_iter()
            .find(|s| s.kind == NotificationSourceKind::KernelPresence)
            .expect("owner must have Kernel presence source")
            .source_id;
        dispatch_owner(serde_json::json!({"SubscribeEvents":{"targets":[],"sources":[source_id]}}))
            .await
            .unwrap();

        let follower = kernel.follow_kernel_presence(router.relay_connection_changes().await);
        let projection = kernel.owned.notification_inventory_projection.clone();

        let before = writes(&kernel);
        set_relay_link(&kernel, true).await;
        until(|| writes(&kernel) > before).await;
        let before = writes(&kernel);
        projection.relay_link_up();
        projection.update(
            Default::default(),
            vec![listed_kernel("kernel-b", "studio")],
        );
        until(|| writes(&kernel) > before).await;
        assert!(
            kernel
                .owned
                .durable_state_store
                .kernel_presence_ledger()
                .unwrap()
                .is_some_and(|raw| raw.contains("studio")),
            "ledger must hold studio before sign-out"
        );

        // Sign out while the live follower runs, then disconnect the old Cloud relay socket.
        kernel
            .configure_relay_with_cloud_profile(None, None, None, true)
            .await
            .unwrap();
        set_relay_link(&kernel, false).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            kernel
                .owned
                .durable_state_store
                .kernel_presence_ledger()
                .unwrap(),
            None,
            "sign-out must leave workflow_notification_kernel_presence empty with no false link-loss row"
        );

        // Same person signs in again and reconnects: studio joins silently (zero false 'online' or
        // 'relay_link_restored' events), and a subsequent real offline transition still fires.
        kernel
            .configure_relay_with_cloud_profile(
                Some("wss://relay.example.test".into()),
                Some("synthetic-token-2078-f2".into()),
                Some(profile),
                true,
            )
            .await
            .unwrap();
        set_relay_link(&kernel, true).await;
        projection.relay_link_up();
        let before = writes(&kernel);
        projection.update(
            Default::default(),
            vec![listed_kernel("kernel-b", "studio")],
        );
        until(|| writes(&kernel) > before).await;
        projection.update(Default::default(), Vec::new());

        let events = until_events(&router, &dispatch_owner, 1).await;
        assert_eq!(told(&events), [("offline", "studio")]);
        drop((follower, router, kernel));
        cleanup(f);
    });
}

async fn until_events<F, Fut>(
    router: &crate::runtime::router::CommandRouter,
    dispatch_owner: &F,
    wanted: usize,
) -> Vec<(String, serde_json::Value)>
where
    F: Fn(serde_json::Value) -> Fut,
    Fut: std::future::Future<Output = Result<LocalDaemonResponse, DaemonError>>,
{
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            router.runtime_state().owned.route_workflow_notifications();
            let LocalDaemonResponse::EventsListed { events, .. } =
                dispatch_owner(serde_json::json!({"ListEvents":{"since":0}}))
                    .await
                    .unwrap()
            else {
                panic!("expected EventsListed");
            };
            if events.len() >= wanted {
                return events
                    .into_iter()
                    .map(|event| match event.value {
                        OutsideEventValue::Notification { output, .. } => {
                            let message: serde_json::Value =
                                serde_json::from_str(output.message()).unwrap();
                            (message["event"].as_str().unwrap().to_owned(), message)
                        }
                        other => panic!("expected a notification, got {other:?}"),
                    })
                    .collect();
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("expected events in time")
}
