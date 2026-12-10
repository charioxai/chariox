//! Row 682: a grant of the kernel's owner lists and follows "Kernel presence" through the real
//! router and reads each change once; a grant of anyone else neither lists nor receives it.
use super::outside_agent_tests::{dispatch, refusal, wait};
use super::tests::router;
use super::*;
use crate::durable_state::workflow_notifications::tests::{cleanup, Fixture};
use crate::runtime::kernel_presence::{KernelPresenceChange, KernelPresenceEvent};

fn change(event: KernelPresenceEvent, since_ms: u64) -> KernelPresenceChange {
    KernelPresenceChange {
        event,
        kernel_id: "kernel-b".into(),
        kernel_name: Some("studio".into()),
        at_ms: crate::session::unix_epoch_ms(),
        since_ms,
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

    // The same state seen twice is one occurrence; the next state is another.
    let offline = change(KernelPresenceEvent::Offline, 10);
    let online = change(KernelPresenceEvent::Online, 20);
    for seen in [&offline, &offline, &online] {
        kernel.owned.emit_kernel_presence(seen).unwrap();
    }
    kernel.owned.route_workflow_notifications();
    let events = wait(&router, &grant, 0).await;
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0].summary, "studio went offline");
    assert_eq!(events[0].at_ms, offline.at_ms);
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
    assert_eq!(occurrence_id, "kernel-b:offline:10");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(output.message()).unwrap(),
        serde_json::json!({
            "title": "studio went offline",
            "event": "offline",
            "kernel_id": "kernel-b",
            "kernel_name": "studio",
            "at_ms": offline.at_ms,
            "since_ms": 10,
        })
    );

    // Delivery is once per occurrence: seeing it again and another pass append nothing.
    kernel.owned.emit_kernel_presence(&offline).unwrap();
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
    kernel
        .owned
        .emit_kernel_presence(&change(KernelPresenceEvent::Offline, 10))
        .unwrap();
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
