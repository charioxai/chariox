//! Row 1223: "a new card was opened for me" is a notification source. A grant of the kernel's
//! owner lists and follows the person's cards through the real router and reads each card's
//! opening and its end once; the card's text and its input stay out of the event.
use super::outside_agent_tests::{dispatch, wait};
use super::tests::router;
use super::*;
use crate::durable_state::workflow_notifications::tests::{cleanup, Fixture};
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind, RuntimeInteractionLevel,
};

async fn person_cards_sources(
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
            .filter(|source| serde_json::to_value(source.kind).unwrap() == "person_cards")
            .collect(),
        other => panic!("expected notification sources, got {other:?}"),
    }
}

/// The occurrence data of each notification event, in order.
fn card_events(events: &[OutsideEvent]) -> Vec<serde_json::Map<String, serde_json::Value>> {
    events
        .iter()
        .filter_map(|event| match &event.value {
            OutsideEventValue::Notification { output, .. } => Some(output.data().clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_owners_grant_follows_the_persons_cards_and_reads_each_opening_and_answer_once() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = kernel.insert_access_grant_for_test(&f.session);
    let home = kernel.owned.config_projection.snapshot().daemon_id;
    let agent = kernel
        .owned
        .session_store
        .get_session(&f.session)
        .unwrap()
        .agents()
        .first()
        .expect("the fixture's Room has an agent")
        .id()
        .to_owned();

    let sources = person_cards_sources(&router, &grant).await;
    assert_eq!(sources.len(), 1, "one source of the person's cards");
    assert_eq!(sources[0].kernel_id, home);
    assert!(sources[0].available);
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

    // An agent of the person's Room asks the person.
    let (answer, _asked) = tokio::sync::oneshot::channel();
    kernel
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                RuntimeInteraction::new(
                    "card-1223",
                    &agent,
                    RuntimeInteractionKind::Permission,
                    RuntimeInteractionLevel::Warning,
                    Some("Approve Tool?".to_string()),
                    "run the private-body-1223 tool",
                    vec![
                        RuntimeInteractionChoice::new("allow_once", "Allow once", "allow", None),
                        RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
                    ],
                    None,
                    Some(300),
                    Some("deny".to_string()),
                ),
            ),
            &f.session,
            answer,
            None,
            None,
            None,
        )
        .unwrap();
    kernel.owned.route_workflow_notifications();
    let events = wait(&router, &grant, 0).await;
    let opened = card_events(&events);
    assert_eq!(opened.len(), 1, "{events:?}");
    assert_eq!(opened[0]["state"], "opened");
    assert_eq!(opened[0]["card_id"], "card-1223");
    assert_eq!(opened[0]["session_id"], f.session.as_str());
    assert_eq!(opened[0]["agent_id"], agent.as_str());
    assert_eq!(opened[0]["kernel_id"], home.as_str());
    assert_eq!(opened[0]["title"], "Approve Tool?");
    let cursor = events.last().unwrap().cursor;

    // The person answers it: one more event, the answer. Routing again adds nothing.
    kernel
        .resolve_runtime_interaction(&f.session, "card-1223", "allow_once", None)
        .await
        .unwrap();
    kernel.owned.route_workflow_notifications();
    kernel.owned.route_workflow_notifications();
    let events = wait(&router, &grant, cursor).await;
    let answered = card_events(&events);
    assert_eq!(answered.len(), 1, "{events:?}");
    assert_eq!(answered[0]["state"], "answered");
    assert_eq!(answered[0]["card_id"], "card-1223");
    assert_eq!(answered[0]["choice_id"], "allow_once");

    // Every event of the source, read again: the opening and the answer, once each, and never
    // the card's text.
    let LocalDaemonResponse::EventsListed { events: all, .. } = dispatch(
        &router,
        &grant,
        serde_json::json!({"ListEvents":{"since":0}}),
    )
    .await
    .unwrap() else {
        panic!("expected events")
    };
    assert_eq!(card_events(&all).len(), 2, "{all:?}");
    assert!(!serde_json::to_string(&all)
        .unwrap()
        .contains("private-body-1223"));
    drop((router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn a_withdrawn_card_ends_once_and_an_end_never_told_open_is_not_told() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = kernel.insert_access_grant_for_test(&f.session);
    let agent = kernel
        .owned
        .session_store
        .get_session(&f.session)
        .unwrap()
        .agents()
        .first()
        .unwrap()
        .id()
        .to_owned();
    let source = person_cards_sources(&router, &grant).await.remove(0);
    dispatch(
        &router,
        &grant,
        serde_json::json!({"SubscribeEvents":{"targets":[],"sources":[source.source_id]}}),
    )
    .await
    .unwrap();
    let question = |id: &str| {
        RuntimeInteraction::new(
            id,
            &agent,
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Warning,
            Some("Approve Tool?".to_string()),
            "a tool call",
            vec![
                RuntimeInteractionChoice::new("allow_once", "Allow once", "allow", None),
                RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
            ],
            None,
            Some(300),
            Some("deny".to_string()),
        )
    };
    let (answer, _asked) = tokio::sync::oneshot::channel();
    kernel
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                question("card-withdrawn"),
            ),
            &f.session,
            answer,
            None,
            None,
            None,
        )
        .unwrap();
    // Its asker withdraws it.
    kernel
        .owned
        .withdraw_runtime_interaction(&f.session, "card-withdrawn")
        .unwrap();
    // An end of a card the person never had (a decision another agent held) tells nothing.
    kernel.owned.queue_person_card(
        &f.session,
        &question("card-never-open"),
        &crate::runtime::state::outside_events::InteractionPhase::cancelled(),
    );
    kernel.owned.route_workflow_notifications();
    kernel.owned.route_workflow_notifications();
    let events = wait(&router, &grant, 0).await;
    let states: Vec<_> = card_events(&events)
        .into_iter()
        .map(|data| (data["card_id"].clone(), data["state"].clone()))
        .collect();
    assert_eq!(
        states,
        [
            ("card-withdrawn".into(), "opened".into()),
            ("card-withdrawn".into(), "withdrawn".into()),
        ],
        "{events:?}"
    );
    drop((router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn another_kernel_of_the_owner_is_offered_the_persons_cards_before_any_card() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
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
    assert_eq!(
        sources
            .iter()
            .filter(|source| source.kind == NotificationSourceKind::PersonCards)
            .count(),
        1,
        "{sources:?}"
    );
    drop((router, kernel));
    cleanup(f);
}

#[tokio::test]
async fn a_kernel_wide_card_for_the_person_opens_and_ends_once_too() {
    let mut f = Fixture::new();
    let router = router(&mut f);
    let kernel = router.runtime_state();
    let grant = kernel.insert_access_grant_for_test(&f.session);
    let source = person_cards_sources(&router, &grant).await.remove(0);
    dispatch(
        &router,
        &grant,
        serde_json::json!({"SubscribeEvents":{"targets":[],"sources":[source.source_id]}}),
    )
    .await
    .unwrap();
    // The person's kernel-wide card (an access decision, as the Vault and calls have): no Room holds it.
    let scope = crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
    let _answer = kernel
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            scope,
            "local",
            RuntimeInteraction::for_kernel_operation(
                "access-1223",
                "access-grant:access-1223",
                "Local kernel access",
                "private-access-copy-1223",
                vec![
                    RuntimeInteractionChoice::new("refuse", "Refuse", "refuse", None),
                    RuntimeInteractionChoice::new("approve", "Approve", "approve", None)
                        .requiring_passkey(),
                ],
            )
            .with_timeout_sec(60),
        )
        .await
        .unwrap();
    kernel.owned.route_workflow_notifications();
    // The person refuses it from their terminal, as the card's owner.
    kernel
        .answer_terminal_runtime_interaction(
            scope,
            "access-1223",
            "refuse",
            None,
            Some("local"),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    kernel.owned.route_workflow_notifications();
    let events = wait(&router, &grant, 0).await;
    let states: Vec<_> = card_events(&events)
        .into_iter()
        .map(|data| {
            (
                data["state"].clone(),
                data["session_id"].clone(),
                data.get("choice_id").cloned(),
            )
        })
        .collect();
    assert_eq!(
        states,
        [
            ("opened".into(), scope.into(), None),
            ("answered".into(), scope.into(), Some("refuse".into())),
        ],
        "{events:?}"
    );
    assert!(!serde_json::to_string(&events)
        .unwrap()
        .contains("private-access-copy-1223"));
    drop((router, kernel));
    cleanup(f);
}
