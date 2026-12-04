use chariox_app_package::{pack, verify, Limits, Manifest, TrustedPublisher, VerificationPolicy};
use chariox_app_runtime::app_inbox::{
    self, Accepted, InboxError, InboxRoute, InboxState, IncomingCatalog, MAX_ATTEMPTS,
    PENDING_LIFETIME_MS,
};
use ed25519_dalek::SigningKey;
use rusqlite::Connection;
use serde_json::json;
use std::collections::BTreeMap;

fn catalog() -> IncomingCatalog {
    let key = SigningKey::from_bytes(&[41; 32]);
    let manifest: Manifest = serde_json::from_value(json!({
        "schema":"chariox.app.v1","appId":"com.example.inbox","version":"1.0.0",
        "publisher":{"id":"com.example","keyId":"developer","name":"Developer"},
        "sdkVersion":"0.8.0","appContractVersion":1,"minKernelProtocol":500,
        "resourcePolicy":"chariox.app.resources.v1","runtime":{"engine":"node","entry":"runtime/main.js"},
        "ui":{"entry":"ui/index.html"},"events":"schemas/events.json","capabilities":{}
    }))
    .unwrap();
    let text = json!({"type":"object","additionalProperties":false,"required":["text"],
        "properties":{"text":{"type":"string"}}});
    let files = BTreeMap::from([
        (
            "runtime/main.js".into(),
            b"export default function register() {}".to_vec(),
        ),
        (
            "ui/index.html".into(),
            b"<!doctype html><title>Inbox</title>".to_vec(),
        ),
        (
            "schemas/events.json".into(),
            serde_json::to_vec(&json!({"events":[
                {"name":"received","schemaVersion":2,"direction":"incoming","payloadSchema":text},
                {"name":"sync","schemaVersion":1,"direction":"both","payloadSchema":text},
                {"name":"changed","schemaVersion":1,"direction":"outgoing","payloadSchema":text},
            ]}))
            .unwrap(),
        ),
    ]);
    let bytes = pack(&manifest, &files, &key, &Limits::default()).unwrap();
    let publisher = TrustedPublisher {
        publisher_id: "com.example".into(),
        key_id: "developer".into(),
        public_key: key.verifying_key(),
    };
    let verified = verify(&bytes, &VerificationPolicy::new(500, vec![publisher])).unwrap();
    IncomingCatalog::compile(&verified).unwrap()
}

fn db() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    app_inbox::initialize(&db).unwrap();
    db
}

fn route(id: &str) -> InboxRoute {
    InboxRoute {
        route_id: id.into(),
        owner_id: "owner".into(),
        installation_id: "installed".into(),
        event_name: "received".into(),
        source_event_type: "dev.chariox.dummy/dummy.test".into(),
        source_event_version: 1,
        active: true,
        paused: false,
        app_managed: false,
        source: None,
    }
}

#[test]
fn catalog_holds_incoming_and_both_events_only() {
    let catalog = catalog();
    assert_eq!(catalog.version("received"), Some(2));
    assert_eq!(catalog.version("sync"), Some(1));
    assert_eq!(catalog.version("changed"), None);
    catalog.validate("received", &json!({"text":"hi"})).unwrap();
    assert!(matches!(
        catalog.validate("received", &json!({"text":1})),
        Err(InboxError::Schema)
    ));
    assert!(matches!(
        catalog.validate("changed", &json!({"text":"hi"})),
        Err(InboxError::Schema)
    ));
}

#[test]
fn routes_are_owned_and_unique() {
    let db = db();
    app_inbox::create_route_in(&db, &route("r1"), 1).unwrap();
    assert!(matches!(
        app_inbox::create_route_in(&db, &route("r1"), 1),
        Err(InboxError::Conflict)
    ));
    assert_eq!(
        app_inbox::routes(&db, "owner", "installed").unwrap(),
        vec![route("r1")]
    );
    assert!(matches!(
        app_inbox::remove_route_in(&db, "someone", "installed", "r1"),
        Err(InboxError::NotFound)
    ));
    app_inbox::remove_route_in(&db, "owner", "installed", "r1").unwrap();
    assert!(app_inbox::route(&db, "owner", "installed", "r1")
        .unwrap()
        .is_none());
}

#[test]
fn paused_generator_routes_and_accepted_work_survive_database_reopen() {
    let path = std::env::temp_dir().join(format!(
        "chariox-inbox-reopen-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db = Connection::open(&path).unwrap();
    app_inbox::initialize(&db).unwrap();
    let mut expected = vec![route("active-control")];
    app_inbox::create_route_in(&db, &expected[0], 1).unwrap();
    for id in ["mentions", "messages", "reactions", "dummy"] {
        let mut route = route(id);
        route.source = Some(app_inbox::InboxSource {
            generator_id: "dev.example.events".into(),
            connection_id: "fixture-connection".into(),
            connection_scope: "fixture-scope".into(),
            filter_json: "null".into(),
            payload_schema_json: None,
            manifest_digest: None,
        });
        app_inbox::create_route_in(&db, &route, 1).unwrap();
        expected.push(route);
    }
    let Accepted::New(sequence) =
        app_inbox::accept_in(&db, &expected[1], "accepted", &json!({"text":"hi"}), 3, 100).unwrap()
    else {
        panic!("first acceptance must be new");
    };
    for route in expected.iter_mut().skip(1) {
        app_inbox::set_route_active_in(&db, "owner", "installed", &route.route_id, false).unwrap();
        route.active = false;
    }
    drop(db);

    let db = Connection::open(&path).unwrap();
    // Opening a kernel initializes an existing schema again. Neither that
    // step nor repeated initialization may undo deployment handover state.
    app_inbox::initialize(&db).unwrap();
    app_inbox::initialize(&db).unwrap();
    expected.sort_by(|left, right| left.route_id.cmp(&right.route_id));
    assert_eq!(
        app_inbox::routes(&db, "owner", "installed").unwrap(),
        expected
    );
    let paused = app_inbox::route(&db, "owner", "installed", "mentions")
        .unwrap()
        .unwrap();
    assert!(matches!(
        app_inbox::accept_in(&db, &paused, "new", &json!({"text":"hi"}), 3, 200),
        Err(InboxError::NotFound)
    ));
    // Pausing admission does not discard work accepted before the handover.
    let due = app_inbox::due(&db, 200, 10).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].sequence, sequence);
    assert_eq!(due[0].occurrence_id, "accepted");
    app_inbox::set_route_active_in(&db, "owner", "installed", "mentions", true).unwrap();
    let resumed = app_inbox::route(&db, "owner", "installed", "mentions")
        .unwrap()
        .unwrap();
    assert_eq!(
        app_inbox::accept_in(&db, &resumed, "accepted", &json!({"text":"hi"}), 3, 200).unwrap(),
        Accepted::Duplicate(sequence)
    );
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn accepting_dedupes_by_source_occurrence() {
    let db = db();
    let route = route("r1");
    let Accepted::New(first) =
        app_inbox::accept_in(&db, &route, "occ-1", &json!({"text":"a"}), 3, 100).unwrap()
    else {
        panic!("first acceptance must be new");
    };
    assert_eq!(
        app_inbox::accept_in(&db, &route, "occ-1", &json!({"text":"a"}), 3, 200).unwrap(),
        Accepted::Duplicate(first)
    );
    assert!(matches!(
        app_inbox::accept_in(&db, &route, "occ-1", &json!({"text":"b"}), 3, 200),
        Err(InboxError::Conflict)
    ));
    let inactive = InboxRoute {
        active: false,
        paused: false,
        app_managed: false,
        ..route.clone()
    };
    assert!(matches!(
        app_inbox::accept_in(&db, &inactive, "occ-2", &json!({}), 3, 200),
        Err(InboxError::NotFound)
    ));
    let due = app_inbox::due(&db, 100, 10).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].occurrence_id, "occ-1");
    assert_eq!(due[0].payload, json!({"text":"a"}));
    app_inbox::delivered_in(&db, first, 3).unwrap();
    assert_eq!(
        app_inbox::counts(&db, &route).unwrap(),
        app_inbox::InboxCounts {
            delivered: 1,
            ..Default::default()
        }
    );
    assert_eq!(app_inbox::state(&db, first).unwrap(), InboxState::Delivered);
    assert!(app_inbox::due(&db, 100, 10).unwrap().is_empty());
    // A settled occurrence stays deduplicated; a replay does not redeliver.
    assert_eq!(
        app_inbox::accept_in(&db, &route, "occ-1", &json!({"text":"a"}), 3, 300).unwrap(),
        Accepted::Duplicate(first)
    );
}

#[test]
fn settled_occurrences_are_pruned_after_the_dedupe_window() {
    let db = db();
    let route = route("r1");
    let Accepted::New(first) =
        app_inbox::accept_in(&db, &route, "occ-old", &json!({"text":"a"}), 3, 1_000).unwrap()
    else {
        panic!("first acceptance must be new");
    };
    app_inbox::delivered_in(&db, first, 3).unwrap();
    // Inside the window a replay is still a duplicate.
    let inside = 1_000 + app_inbox::DEDUPE_WINDOW_MS - 1;
    assert_eq!(
        app_inbox::accept_in(&db, &route, "occ-old", &json!({"text":"a"}), 3, inside).unwrap(),
        Accepted::Duplicate(first)
    );
    // Past it, the next acceptance prunes the settled row.
    let past = 1_000 + app_inbox::DEDUPE_WINDOW_MS;
    app_inbox::accept_in(&db, &route, "occ-new", &json!({"text":"b"}), 3, past).unwrap();
    assert_eq!(
        app_inbox::counts(&db, &route).unwrap(),
        app_inbox::InboxCounts {
            pending: 1,
            ..Default::default()
        }
    );
    // An installation that accepts nothing more is pruned by the delivery pass.
    let idle = InboxRoute {
        installation_id: "idle".into(),
        ..route.clone()
    };
    let Accepted::New(settled) =
        app_inbox::accept_in(&db, &idle, "occ-idle", &json!({"text":"c"}), 3, past).unwrap()
    else {
        panic!("first acceptance must be new");
    };
    app_inbox::delivered_in(&db, settled, 3).unwrap();
    assert_eq!(app_inbox::counts(&db, &idle).unwrap().delivered, 1);
    app_inbox::due(&db, past + app_inbox::DEDUPE_WINDOW_MS, 10).unwrap();
    assert_eq!(app_inbox::counts(&db, &idle).unwrap().delivered, 0);
}

#[test]
fn failures_back_off_then_poison() {
    let db = db();
    let Accepted::New(sequence) =
        app_inbox::accept_in(&db, &route("r1"), "occ", &json!({"text":"a"}), 1, 0).unwrap()
    else {
        panic!();
    };
    let mut now = 0;
    for attempt in 1..MAX_ATTEMPTS {
        assert_eq!(
            app_inbox::failed_attempt_in(&db, sequence, now).unwrap(),
            InboxState::Retryable
        );
        assert!(
            app_inbox::due(&db, now, 10).unwrap().is_empty(),
            "attempt {attempt} backs off"
        );
        now += 60_000;
        let due = app_inbox::due(&db, now, 10).unwrap();
        assert_eq!(due[0].attempts, attempt);
    }
    assert_eq!(
        app_inbox::failed_attempt_in(&db, sequence, now).unwrap(),
        InboxState::Failed
    );
    // The settled occurrence still names itself for the owner's notice.
    assert_eq!(
        app_inbox::occurrence(&db, sequence).unwrap(),
        app_inbox::OccurrenceSummary {
            owner_id: "owner".into(),
            installation_id: "installed".into(),
            route_id: "r1".into(),
            event_name: "received".into(),
            occurrence_id: "occ".into(),
            attempts: MAX_ATTEMPTS,
        }
    );
    assert!(matches!(
        app_inbox::occurrence(&db, sequence + 1),
        Err(InboxError::NotFound)
    ));
    assert!(app_inbox::due(&db, u64::MAX / 2, 10).unwrap().is_empty());
    assert!(matches!(
        app_inbox::delivered_in(&db, sequence, 1),
        Err(InboxError::NotFound)
    ));
}

#[test]
fn postponing_spends_no_attempt_and_old_occurrences_expire() {
    let db = db();
    let Accepted::New(sequence) =
        app_inbox::accept_in(&db, &route("r1"), "occ", &json!({"text":"a"}), 1, 0).unwrap()
    else {
        panic!();
    };
    app_inbox::postpone_in(&db, sequence, 5_000).unwrap();
    assert!(app_inbox::due(&db, 4_999, 10).unwrap().is_empty());
    assert_eq!(app_inbox::due(&db, 5_000, 10).unwrap()[0].attempts, 0);
    assert!(app_inbox::due(&db, PENDING_LIFETIME_MS, 10)
        .unwrap()
        .is_empty());
    assert_eq!(
        app_inbox::state(&db, sequence).unwrap(),
        InboxState::Expired
    );
}

#[test]
fn routes_are_scoped_per_owner_and_installation_and_removal_keeps_accepted_work() {
    let db = db();
    app_inbox::create_route_in(&db, &route("mail"), 1).unwrap();
    let other = InboxRoute {
        owner_id: "someone".into(),
        ..route("mail")
    };
    // Another owner's route of the same name neither conflicts nor sees it.
    app_inbox::create_route_in(&db, &other, 1).unwrap();
    app_inbox::accept_in(&db, &route("mail"), "occ-1", &json!({"text":"a"}), 1, 0).unwrap();
    assert!(matches!(
        app_inbox::accept_in(&db, &other, "occ-1", &json!({"text":"b"}), 1, 0).unwrap(),
        Accepted::New(_)
    ));
    assert_eq!(app_inbox::counts(&db, &other).unwrap().pending, 1);
    // A settled occurrence of the route, and one still pending.
    let Accepted::New(settled) =
        app_inbox::accept_in(&db, &route("mail"), "occ-0", &json!({"text":"z"}), 1, 0).unwrap()
    else {
        panic!("new occurrence expected");
    };
    app_inbox::delivered_in(&db, settled, 1).unwrap();
    app_inbox::remove_route_in(&db, "owner", "installed", "mail").unwrap();
    assert!(app_inbox::route(&db, "owner", "installed", "mail")
        .unwrap()
        .is_none());
    // Pending delivery and settled replay receipts both survive route removal.
    assert_eq!(
        app_inbox::state(&db, settled).unwrap(),
        InboxState::Delivered
    );
    let due = app_inbox::due(&db, 10, 10).unwrap();
    assert_eq!(due.len(), 2);
    let kept = due
        .iter()
        .find(|item| item.owner_id == "owner")
        .expect("the removed route's accepted occurrence");
    assert_eq!(
        (kept.route_id.as_str(), kept.occurrence_id.as_str()),
        ("mail", "occ-1")
    );
    // A replacement inherits pending work and settled replay receipts.
    app_inbox::create_route_in(&db, &route("mail"), 2).unwrap();
    assert_eq!(app_inbox::counts(&db, &route("mail")).unwrap().pending, 1);
    assert_eq!(app_inbox::counts(&db, &route("mail")).unwrap().delivered, 1);
    assert!(matches!(
        app_inbox::accept_in(&db, &route("mail"), "occ-1", &json!({"text":"a"}), 1, 3).unwrap(),
        Accepted::Duplicate(_)
    ));
    assert!(matches!(
        app_inbox::accept_in(&db, &route("mail"), "occ-2", &json!({"text":"c"}), 1, 3).unwrap(),
        Accepted::New(_)
    ));
    let due = app_inbox::due(&db, 10, 10).unwrap();
    assert_eq!(due.len(), 3);
    assert!(due.iter().all(|item| item.accepted_generation == 1));
    app_inbox::undeliverable_in(&db, due[0].sequence).unwrap();
    assert_eq!(
        app_inbox::state(&db, due[0].sequence).unwrap(),
        InboxState::Failed
    );
}

#[test]
fn generator_routes_carry_their_connection_and_an_opaque_binding_id() {
    let db = db();
    let fed = InboxRoute {
        source: Some(app_inbox::InboxSource {
            generator_id: "dev.chariox.dummy".into(),
            connection_id: "connection-1".into(),
            connection_scope: "workspace:1".into(),
            filter_json: "null".into(),
            payload_schema_json: None,
            manifest_digest: None,
        }),
        ..route("fed")
    };
    app_inbox::create_route_in(&db, &fed, 1).unwrap();
    app_inbox::create_route_in(&db, &route("manual"), 1).unwrap();
    assert_eq!(app_inbox::generator_routes(&db).unwrap(), vec![fed.clone()]);
    let binding = fed.binding_id();
    assert!(binding.starts_with("app-route-") && !binding.contains("owner"));
    assert_ne!(binding, route("manual").binding_id());
}

#[test]
fn generator_fed_routes_are_capped_across_the_kernel_at_create() {
    let db = db();
    let fed = |installation: usize, index: usize| InboxRoute {
        route_id: format!("r{index}"),
        installation_id: format!("app{installation}"),
        source: Some(app_inbox::InboxSource {
            generator_id: "dev.chariox.dummy".into(),
            connection_id: "connection".into(),
            connection_scope: "default".into(),
            filter_json: "null".into(),
            payload_schema_json: None,
            manifest_digest: None,
        }),
        ..route("r")
    };
    let tx = db.unchecked_transaction().unwrap();
    for created in 0..app_inbox::MAX_GENERATOR_ROUTES {
        let (installation, index) = (
            created / app_inbox::MAX_ROUTES,
            created % app_inbox::MAX_ROUTES,
        );
        app_inbox::create_route_in(&tx, &fed(installation, index), 1).unwrap();
    }
    let next = app_inbox::MAX_GENERATOR_ROUTES / app_inbox::MAX_ROUTES;
    assert!(matches!(
        app_inbox::create_route_in(&tx, &fed(next, 0), 1),
        Err(InboxError::Limit)
    ));
    // A route the owner feeds itself is not generator-fed.
    app_inbox::create_route_in(
        &tx,
        &InboxRoute {
            installation_id: format!("app{next}"),
            ..route("own")
        },
        1,
    )
    .unwrap();
    assert_eq!(
        app_inbox::generator_routes(&tx).unwrap().len(),
        app_inbox::MAX_GENERATOR_ROUTES
    );
}

#[test]
fn oversized_payload_returns_payload_too_large_distinct_from_full_and_does_not_count_as_overflow() {
    let db = db();
    let route = route("mail");
    app_inbox::create_route_in(&db, &route, 1).unwrap();
    let oversized = json!({"text": "x".repeat(app_inbox::MAX_PAYLOAD_BYTES + 32)});
    assert!(matches!(
        app_inbox::accept_in(&db, &route, "occ-huge", &oversized, 3, 100),
        Err(InboxError::PayloadTooLarge)
    ));
    let counts = app_inbox::counts(&db, &route).unwrap();
    assert_eq!(counts.pending, 0);
    assert_eq!(counts.overflow_rejected, 0);
    assert_eq!(counts.last_overflow_at_ms, None);
}

#[test]
fn full_inbox_returns_retryable_full_records_overflow_allows_duplicates_and_recovers_after_drain() {
    let mut db = db();
    let route = route("mail");
    app_inbox::create_route_in(&db, &route, 1).unwrap();
    {
        let tx = db.transaction().unwrap();
        for i in 0..app_inbox::MAX_PENDING {
            app_inbox::accept_in(&tx, &route, &format!("occ-{i}"), &json!({"i": i}), 3, 1_000)
                .unwrap();
        }
        tx.commit().unwrap();
    }
    // Duplicate of an already-accepted occurrence remains idempotent even at capacity.
    assert!(matches!(
        app_inbox::accept_in(&db, &route, "occ-0", &json!({"i": 0}), 3, 2_000),
        Ok(Accepted::Duplicate(_))
    ));
    // A brand-new occurrence at capacity fails with InboxError::Full and records visible overflow.
    assert!(matches!(
        app_inbox::accept_in(&db, &route, "occ-overflow", &json!({"i": 9999}), 3, 2_500),
        Err(InboxError::Full)
    ));
    // Repeated retries while still full increment the rejected-delivery-attempts counter and update timestamp.
    assert!(matches!(
        app_inbox::accept_in(&db, &route, "occ-overflow", &json!({"i": 9999}), 3, 2_550),
        Err(InboxError::Full)
    ));
    let counts = app_inbox::counts(&db, &route).unwrap();
    assert_eq!(counts.pending, app_inbox::MAX_PENDING as u64);
    assert_eq!(counts.overflow_rejected, 2);
    assert_eq!(counts.last_overflow_at_ms, Some(2_550));

    // Drain one pending occurrence -> previously rejected occurrence is now accepted once.
    let due = app_inbox::due(&db, 2_600, 1).unwrap();
    assert_eq!(due.len(), 1);
    app_inbox::delivered_in(&db, due[0].sequence, 3).unwrap();
    let Accepted::New(seq) =
        app_inbox::accept_in(&db, &route, "occ-overflow", &json!({"i": 9999}), 3, 2_700).unwrap()
    else {
        panic!("expected fresh acceptance after drain");
    };
    assert_eq!(
        app_inbox::accept_in(&db, &route, "occ-overflow", &json!({"i": 9999}), 3, 2_800).unwrap(),
        Accepted::Duplicate(seq)
    );
    let after = app_inbox::counts(&db, &route).unwrap();
    assert_eq!(after.delivered, 1);
    assert_eq!(after.overflow_rejected, 2);
    assert_eq!(after.last_overflow_at_ms, Some(2_550));
}

#[test]
fn initialize_repairs_partial_overflow_schema_when_only_first_column_exists() {
    let db = Connection::open_in_memory().unwrap();
    app_inbox::initialize(&db).unwrap();
    // Simulate a database interrupted after adding `overflow_rejected` and before adding `last_overflow_at_ms`.
    db.execute_batch("ALTER TABLE app_inbox_routes DROP COLUMN last_overflow_at_ms;")
        .unwrap();
    let has_last_before: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('app_inbox_routes') WHERE name='last_overflow_at_ms')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!has_last_before);

    // Re-running initialize must detect and add the missing `last_overflow_at_ms` column independently.
    app_inbox::initialize(&db).unwrap();
    let has_last_after: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('app_inbox_routes') WHERE name='last_overflow_at_ms')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(has_last_after);

    let route = route("repaired");
    app_inbox::create_route_in(&db, &route, 1).unwrap();
    let counts = app_inbox::counts(&db, &route).unwrap();
    assert_eq!(counts.overflow_rejected, 0);
    assert_eq!(counts.last_overflow_at_ms, None);
}

#[test]
fn claimed_in_flight_item_survives_capacity_expiry_while_unclaimed_second_item_expires_and_cannot_be_claimed(
) {
    let mut db = db();
    let route = route("mail");
    app_inbox::create_route_in(&db, &route, 1).unwrap();
    {
        let tx = db.transaction().unwrap();
        for i in 0..app_inbox::MAX_PENDING {
            app_inbox::accept_in(&tx, &route, &format!("occ-{i}"), &json!({"i": i}), 3, 1_000)
                .unwrap();
        }
        tx.commit().unwrap();
    }
    // Pump selects a two-item page just before the deadline.
    let deadline = 1_000 + app_inbox::PENDING_LIFETIME_MS;
    let page = app_inbox::due(&db, deadline - 1, 2).unwrap();
    assert_eq!(page.len(), 2);
    let first_seq = page[0].sequence;
    let second_seq = page[1].sequence;

    // Claim item 1 immediately before invoking its handler.
    assert_eq!(
        app_inbox::claim_delivery_in(&db, first_seq, deadline - 1).unwrap(),
        Some(deadline)
    );
    // Double-claiming an already in-flight item returns None.
    assert_eq!(
        app_inbox::claim_delivery_in(&db, first_seq, deadline - 1).unwrap(),
        None
    );

    // While item 1's handler runs, the clock crosses `deadline` and a new occurrence arrives at capacity:
    // unclaimed overdue items (including item 2!) expire and clear their payloads, while claimed item 1 stays protected.
    assert!(matches!(
        app_inbox::accept_in(
            &db,
            &route,
            "fresh-while-in-flight",
            &json!({"ok": true}),
            3,
            deadline + 50
        ),
        Ok(Accepted::New(_))
    ));
    assert_eq!(
        app_inbox::state(&db, first_seq).unwrap(),
        InboxState::Accepted,
        "claimed in-flight item must not be expired by accept_in at capacity"
    );
    assert_eq!(
        app_inbox::state(&db, second_seq).unwrap(),
        InboxState::Expired,
        "unclaimed second item in the page must expire once deadline passes"
    );

    // Item 1 completes after the deadline: settlement records `delivered`.
    app_inbox::delivered_in(&db, first_seq, 3).unwrap();
    assert_eq!(
        app_inbox::state(&db, first_seq).unwrap(),
        InboxState::Delivered
    );

    // Pump moves to item 2: claim fails (returns None) and expired row can never be marked delivered!
    assert_eq!(
        app_inbox::claim_delivery_in(&db, second_seq, deadline + 50).unwrap(),
        None
    );
    assert!(matches!(
        app_inbox::delivered_in(&db, second_seq, 3),
        Err(InboxError::NotFound)
    ));
    assert_eq!(
        app_inbox::state(&db, second_seq).unwrap(),
        InboxState::Expired
    );

    let counts = app_inbox::counts(&db, &route).unwrap();
    assert_eq!(counts.delivered, 1);
    assert_eq!(counts.expired, (app_inbox::MAX_PENDING - 1) as u64);
    assert_eq!(counts.pending, 1);
}

#[test]
fn claim_delivery_expires_overdue_unclaimed_item_and_startup_initialize_clears_stale_claims() {
    let mut db = db();
    let route = route("mail");
    app_inbox::create_route_in(&db, &route, 1).unwrap();
    let Accepted::New(seq1) =
        app_inbox::accept_in(&db, &route, "occ-1", &json!({"i": 1}), 3, 1_000).unwrap()
    else {
        panic!("expected new item 1");
    };
    let Accepted::New(seq2) =
        app_inbox::accept_in(&db, &route, "occ-2", &json!({"i": 2}), 3, 1_000).unwrap()
    else {
        panic!("expected new item 2");
    };
    let deadline = 1_000 + app_inbox::PENDING_LIFETIME_MS;
    let page = app_inbox::due(&db, deadline - 10, 2).unwrap();
    assert_eq!(page.len(), 2);

    // Claim item 1 before deadline, then let clock cross deadline before claiming item 2 (with no accept_in).
    assert_eq!(
        app_inbox::claim_delivery_in(&db, seq1, deadline - 10).unwrap(),
        Some(deadline)
    );
    assert_eq!(
        app_inbox::claim_delivery_in(&db, seq2, deadline).unwrap(),
        None
    );
    assert_eq!(app_inbox::state(&db, seq2).unwrap(), InboxState::Expired);

    // While item 1 is claimed, a simulated kernel restart (`initialize`) releases the stale in_flight claim.
    app_inbox::initialize(&db).unwrap();
    assert!(app_inbox::due(&db, deadline - 1, 10)
        .unwrap()
        .iter()
        .any(|item| item.sequence == seq1));
    // And once past deadline after restart, `due` expires it normally.
    assert!(app_inbox::due(&db, deadline, 10).unwrap().is_empty());
    assert_eq!(app_inbox::state(&db, seq1).unwrap(), InboxState::Expired);

    // Corrupt expires_at_ms causes claim_delivery_in to return Err so the transaction rolls back in_flight=0.
    let Accepted::New(corrupt_seq) =
        app_inbox::accept_in(&db, &route, "occ-corrupt", &json!({"i": 3}), 3, 1_000).unwrap()
    else {
        panic!("expected new item 3");
    };
    db.execute(
        "UPDATE app_inbox SET expires_at_ms='not-an-int' WHERE sequence=?1",
        [corrupt_seq],
    )
    .unwrap();
    {
        let tx = db.transaction().unwrap();
        assert!(app_inbox::claim_delivery_in(&tx, corrupt_seq, 2_000).is_err());
        // Dropping `tx` without commit rolls back the `in_flight=1` write.
    }
    let in_flight: i64 = db
        .query_row(
            "SELECT in_flight FROM app_inbox WHERE sequence=?1",
            [corrupt_seq],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        in_flight, 0,
        "rolled-back claim must never leak in_flight=1"
    );
}

#[test]
fn accept_expires_overdue_pending_rows_before_checking_capacity() {
    let mut db = db();
    let route = route("mail");
    app_inbox::create_route_in(&db, &route, 1).unwrap();
    {
        let tx = db.transaction().unwrap();
        for i in 0..app_inbox::MAX_PENDING {
            app_inbox::accept_in(&tx, &route, &format!("old-{i}"), &json!({"i": i}), 3, 1_000)
                .unwrap();
        }
        tx.commit().unwrap();
    }
    let expired_at = 1_000 + app_inbox::PENDING_LIFETIME_MS;
    assert!(matches!(
        app_inbox::accept_in(
            &db,
            &route,
            "fresh-after-expiry",
            &json!({"ok": true}),
            3,
            expired_at
        ),
        Ok(Accepted::New(_))
    ));
    let counts = app_inbox::counts(&db, &route).unwrap();
    assert_eq!(counts.pending, 1);
    assert_eq!(counts.expired, app_inbox::MAX_PENDING as u64);
    assert_eq!(counts.overflow_rejected, 0);
}

#[path = "app_inbox/route_removal.rs"]
mod route_removal;
