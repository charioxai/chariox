use super::*;
use crate::runtime::app_operation_budget::AppOperationBudget;
use std::sync::Arc;
use rusqlite::Connection;
use crate::durable_state::DurableKernelStateStore;
use crate::durable_state::DurableWriterRequest;
use chariox_app_runtime::app_outbox::Receipt;
use chariox_app_runtime::app_outbox::ReceiptState;
use std::sync::mpsc;
#[path = "dispatch_tests.rs"]
mod dispatch_tests;
#[path = "fixtures.rs"]
mod fixtures;
#[path = "maintenance_tests.rs"]
mod maintenance_tests;
use crate::durable_state::{
    app_automations::{AppAutomationMutation, WorkflowAutomationTarget},
    app_state::{AppStateOperation, AppStateOutcome},
};
use crate::session::SessionService;
use chariox_app_runtime::app_outbox::{Artifact, Invocation, Occurrence};
use fixtures::{workflow, Fixture};

fn budget() -> AppOperationBudget {
    AppOperationBudget::fixture(
        tokio::time::Instant::now() + std::time::Duration::from_secs(30),
        || false,
    )
}
fn setup(fixture: &Fixture) -> (DurableKernelStateStore, SessionService, String, Receipt) {
    let store = fixture.open();
    let (sessions, session, publication) = workflow();
    store
        .persist_workflow_runtime_transition(&sessions.get_session(&session).unwrap(), "fixture")
        .unwrap();
    let target =
        WorkflowAutomationTarget::resolve(&sessions, "local", &session, &publication, None)
            .unwrap();
    store
        .mutate_app_automation(
            "local",
            fixture.catalog.clone(),
            AppAutomationMutation::Configure {
                previous_target: None,
                automation_id: "automation".into(),
                expected_revision: 0,
                event_name: "changed".into(),
                target,
                scheduled: false,
            },
            budget(),
        )
        .unwrap();
    let occurred_at = crate::session::unix_epoch_ms();
    let occurrence = Occurrence {
        automation_id: "automation".into(),
        occurrence_id: chariox_app_runtime::app_outbox::occurrence_id("first", occurred_at)
            .unwrap(),
        event_version: 1,
        occurred_at_ms: occurred_at,
        schedule_revision: None,
        payload: serde_json::json!({}),
        invocation: Invocation {
            prompt: "Review the change".into(),
            artifacts: vec![
                Artifact {
                    name: "host.txt".into(),
                    media_type: "text/plain".into(),
                    reference: "file:///private/host-secret".into(),
                    size_bytes: None,
                    digest: None,
                },
                Artifact {
                    name: "remote.txt".into(),
                    media_type: "text/plain".into(),
                    reference: "https://ambient.example/private".into(),
                    size_bytes: None,
                    digest: None,
                },
                Artifact {
                    name: "other.txt".into(),
                    media_type: "text/plain".into(),
                    reference: "artifact:other-installation".into(),
                    size_bytes: None,
                    digest: None,
                },
            ],
        },
    };
    let AppStateOutcome::Receipt(receipt) = store
        .execute_app_state(
            "local",
            fixture.catalog.clone(),
            AppStateOperation::Emit(occurrence),
            budget(),
        )
        .unwrap()
    else {
        panic!("expected receipt")
    };
    (store, sessions, session, receipt)
}
fn prepare(
    store: &DurableKernelStateStore,
    sessions: &mut SessionService,
    fixture: &Fixture,
    receipt: &Receipt,
) -> Arc<PreparedAppEvent> {
    let candidate = store
        .app_event_candidate("local", fixture.catalog.clone(), &receipt.receipt_id)
        .unwrap();
    Arc::new(PreparedAppEvent::prepare(sessions, candidate).unwrap())
}
fn queued_count(db: &Connection) -> i64 {
    db.query_row(
        "SELECT count(*) FROM durable_workflow_hot_entities WHERE entity_kind='queued_prompt'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn handoff_commits_workflow_queue_and_outbox_receipt_together_then_projects() {
    let fixture = Fixture::new();
    let (store, mut sessions, session, receipt) = setup(&fixture);
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    assert!(sessions
        .get_session(&session)
        .unwrap()
        .workflow_queued_prompts()
        .is_empty());
    let queued = store
        .commit_app_event_queue(prepared.clone(), budget())
        .unwrap();
    assert_eq!(queued.state, ReceiptState::Queued);
    // The durable operation itself never publishes its tentative SessionService clone.
    assert!(sessions
        .get_session(&session)
        .unwrap()
        .workflow_queued_prompts()
        .is_empty());
    sessions.restore_session(prepared.session().clone());
    assert_eq!(
        sessions
            .get_session(&session)
            .unwrap()
            .workflow_queued_prompts()
            .len(),
        1
    );
    let db = Connection::open(fixture.root.join("kernel.sqlite")).unwrap();
    assert_eq!(queued_count(&db), 1);
    assert_eq!(
        db.query_row(
            "SELECT queued_prompt_id FROM app_outbox WHERE receipt_id=?1",
            [&receipt.receipt_id],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        queued.queued_prompt_id.unwrap()
    );
    drop(db);
    drop(store);
    let reopened = fixture.open();
    let duplicate = reopened
        .app_event_candidate("local", fixture.catalog.clone(), &receipt.receipt_id)
        .unwrap();
    assert_eq!(duplicate.receipt().state, ReceiptState::Queued);
    assert!(PreparedAppEvent::prepare(&mut sessions, duplicate).is_err());
    assert_eq!(
        queued_count(&Connection::open(fixture.root.join("kernel.sqlite")).unwrap()),
        1
    );
}

#[test]
fn sql_failure_or_retarget_keeps_previous_session_and_receipt() {
    let fixture = Fixture::new();
    let (store, mut sessions, session, receipt) = setup(&fixture);
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    let db = Connection::open(fixture.root.join("kernel.sqlite")).unwrap();
    db.execute_batch("CREATE TRIGGER fail_app_queue BEFORE INSERT ON durable_state_events WHEN NEW.kind='workflow.runtime.updated' BEGIN SELECT RAISE(ABORT,'fixture queue failure'); END;").unwrap();
    assert!(store
        .commit_app_event_queue(prepared.clone(), budget())
        .is_err());
    assert_eq!(queued_count(&db), 0);
    assert_eq!(
        store
            .app_event_candidate("local", fixture.catalog.clone(), &receipt.receipt_id)
            .unwrap()
            .receipt(),
        &receipt
    );
    assert!(sessions
        .get_session(&session)
        .unwrap()
        .workflow_queued_prompts()
        .is_empty());
    db.execute_batch(
        "DROP TRIGGER fail_app_queue; UPDATE app_automations SET revision=revision+1;",
    )
    .unwrap();
    assert!(store.commit_app_event_queue(prepared, budget()).is_err());
    assert_eq!(queued_count(&db), 0);
}

#[test]
fn stale_hot_state_cannot_overwrite_another_queued_transition() {
    let fixture = Fixture::new();
    let (store, mut sessions, session, receipt) = setup(&fixture);
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    let db = Connection::open(fixture.root.join("kernel.sqlite")).unwrap();
    db.execute("INSERT INTO durable_workflow_hot_entities(owner_id,session_id,entity_kind,entity_id,payload_json,updated_at_ms)
        SELECT owner_id,session_id,'queued_prompt','other','{}',updated_at_ms FROM durable_workflow_hot_entities WHERE session_id=?1 LIMIT 1",[&session]).unwrap();
    assert!(matches!(
        store.commit_app_event_queue(prepared, budget()),
        Err(AppEventDeliveryError::Conflict)
    ));
    assert_eq!(queued_count(&db), 1);
    assert_eq!(
        store
            .app_event_candidate("local", fixture.catalog.clone(), &receipt.receipt_id)
            .unwrap()
            .receipt(),
        &receipt
    );
}

#[test]
fn artifacts_remain_metadata_and_app_source_cannot_name_legacy_event_authority() {
    let fixture = Fixture::new();
    let (store, mut sessions, session, receipt) = setup(&fixture);
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    let queued = prepared
        .session()
        .workflow_queued_prompts()
        .front()
        .unwrap();
    let invocation = queued.publication_invocation().unwrap();
    assert_eq!(invocation.transport, "app_event");
    assert_eq!(invocation.hook_id.as_deref(), Some("automation"));
    // All existing legacy event context/action lookups require "event".
    assert_ne!(invocation.transport, "event");
    assert_eq!(
        invocation.artifacts[0]["reference"],
        "file:///private/host-secret"
    );
    assert_eq!(
        invocation.artifacts[1]["reference"],
        "https://ambient.example/private"
    );
    assert_eq!(
        invocation.artifacts[2]["reference"],
        "artifact:other-installation"
    );
    let run = sessions
        .invoke_queued_workflow_endpoint(&session, queued)
        .unwrap();
    assert_eq!(run.invocation_prompt(), Some("Review the change"));
    assert_eq!(run.publication_invocation().unwrap().artifacts.len(), 3);
    // The canonical workflow invocation creates text messages; artifact metadata
    // is not an inline attachment or host file injected into the prompt.
    for message in run.messages() {
        assert!(!message.handoff_payload().contains("host-secret"));
    }
}

#[test]
fn lost_commit_reply_is_reconciled_with_a_new_durable_write_without_a_second_queue_item() {
    let fixture = Fixture::new();
    let (store, mut sessions, _session, receipt) = setup(&fixture);
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    let committed = store
        .commit_app_event_queue(prepared.clone(), budget())
        .unwrap();
    let mut db = Connection::open(fixture.root.join("kernel.sqlite")).unwrap();
    db.execute_batch("PRAGMA synchronous=FULL;").unwrap();
    let before: i64 = db
        .query_row("SELECT count(*) FROM durable_state_events", [], |r| {
            r.get(0)
        })
        .unwrap();
    let recovered = reconcile_commit(&mut db, &prepared, rusqlite::Error::InvalidQuery).unwrap();
    assert_eq!(recovered, committed);
    assert_eq!(queued_count(&db), 1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM durable_state_events", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        before + 1
    );
    // Failure of the recovery durability barrier cannot be acknowledged merely
    // because the first commit's queue item is still visible.
    db.execute_batch("CREATE TRIGGER fail_recovery BEFORE INSERT ON durable_state_events BEGIN SELECT RAISE(ABORT,'fixture recovery failure'); END;").unwrap();
    assert!(matches!(
        reconcile_commit(&mut db, &prepared, rusqlite::Error::InvalidQuery),
        Err(AppEventDeliveryError::CommitUnknown)
    ));
    assert_eq!(queued_count(&db), 1);
}

#[test]
fn admission_cancellation_and_revocation_do_not_publish_the_tentative_queue() {
    use chariox_app_runtime::publisher_trust::{PublisherTrustRegistry, TrustDecision};
    let fixture = Fixture::new();
    let (store, mut sessions, session, receipt) = setup(&fixture);
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    let cancelled = AppOperationBudget::fixture(
        tokio::time::Instant::now() + std::time::Duration::from_secs(30),
        || true,
    );
    assert!(store
        .commit_app_event_queue(prepared.clone(), cancelled)
        .is_err());
    let mut db = Connection::open(fixture.root.join("kernel.sqlite")).unwrap();
    PublisherTrustRegistry::new(&mut db)
        .revoke(
            "local",
            "com.example",
            "automation-key",
            1,
            &TrustDecision {
                decision_id: "revoke".into(),
                authority_ref: "kernel-test".into(),
            },
            crate::session::unix_epoch_ms(),
        )
        .unwrap();
    assert!(store.commit_app_event_queue(prepared, budget()).is_err());
    assert_eq!(queued_count(&db), 0);
    assert!(sessions
        .get_session(&session)
        .unwrap()
        .workflow_queued_prompts()
        .is_empty());
}

#[test]
fn unknown_commit_stops_writer_and_rejects_already_queued_and_future_ordinary_writes() {
    use super::super::{DurableWriteOperation, DurableWriteRequest};
    let fixture = Fixture::new();
    let (store, mut sessions, session, receipt) = setup(&fixture);
    let mut prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    Arc::get_mut(&mut prepared).unwrap().fault_after_commit =
        Some(Arc::new(preparation::TestCommitFault {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }));
    let task_store = store.clone();
    let task = std::thread::spawn(move || task_store.commit_app_event_queue(prepared, budget()));
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    let (response, receiver) = mpsc::channel();
    let operation = || DurableWriteOperation::Event {
        event_id: "must-not-commit".into(),
        kind: "fixture.stale".into(),
        subject_id: None,
        timestamp_ms: crate::session::unix_epoch_ms(),
        payload_json: "{}".into(),
    };
    // This ordinary write is actually queued behind the uncertain handoff.
    store
        .writer
        .enqueue(DurableWriterRequest::Ordinary(DurableWriteRequest {
            observation: None,
            operation: operation(),
            response,
        }))
        .unwrap();
    release_tx.send(()).unwrap();
    assert!(matches!(
        task.join().unwrap(),
        Err(AppEventDeliveryError::CommitUnknown)
    ));
    assert!(matches!(
        receiver.recv_timeout(std::time::Duration::from_secs(5)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    assert!(store.writer.execute(operation()).is_err());
    assert!(store
        .execute_app_state(
            "local",
            fixture.catalog.clone(),
            AppStateOperation::Status {
                receipt_id: receipt.receipt_id.clone()
            },
            budget()
        )
        .is_err());
    let db = Connection::open(fixture.root.join("kernel.sqlite")).unwrap();
    assert_eq!(queued_count(&db), 1);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM durable_state_events WHERE event_id='must-not-commit'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert!(sessions
        .get_session(&session)
        .unwrap()
        .workflow_queued_prompts()
        .is_empty());
    drop(db);
    drop(store);
    let reopened = fixture.open();
    assert_eq!(
        reopened
            .app_event_candidate("local", fixture.catalog.clone(), &receipt.receipt_id)
            .unwrap()
            .receipt()
            .state,
        ReceiptState::Queued
    );
    // Restart reconstructs the authoritative queue from the ordinary hot store.
    let states = reopened
        .load_workflow_hot_states(sessions.get_session(&session).unwrap().host_daemon_id())
        .unwrap();
    assert_eq!(
        states
            .iter()
            .find(|(id, _)| id == &session)
            .unwrap()
            .1
            .workflow_queued_prompts
            .len(),
        1
    );
}

#[test]
fn an_app_with_undelivered_events_is_not_idle_until_they_are_queued() {
    let fixture = Fixture::new();
    let (store, mut sessions, _session, receipt) = setup(&fixture);
    let installation = fixture.catalog.installation_id().to_owned();
    assert!(store.has_deliverable_app_events("local", &installation));
    assert!(!store.has_deliverable_app_events("other", &installation));
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    store.commit_app_event_queue(prepared, budget()).unwrap();
    assert!(!store.has_deliverable_app_events("local", &installation));
}

#[test]
fn an_event_is_queued_while_its_target_publication_serves_a_deployment() {
    let fixture = Fixture::new();
    let (store, mut sessions, session, receipt) = setup(&fixture);
    // A deployed publication's runtime state changes in memory only.
    let publication = sessions
        .get_session(&session)
        .unwrap()
        .workflow_publications()[0]
        .id()
        .to_owned();
    sessions
        .register_workflow_publication_endpoint(
            &session,
            &publication,
            "running",
            "http://127.0.0.1:1/",
            serde_json::json!({"kind": "tunnel", "status": "running", "expires_at_ms": 1}),
        )
        .unwrap();
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    let queued = store.commit_app_event_queue(prepared, budget()).unwrap();
    assert_eq!(queued.state, ReceiptState::Queued);
}

/// The typed handoff hit the bug: a full disk failed it with an unknown
/// outcome and fenced the writer. Now it is an ordinary failure, the writer
/// keeps serving, and the same handoff succeeds once space is back.
#[test]
fn a_full_disk_fails_the_handoff_without_stopping_the_writer() {
    use crate::durable_state::storage_full::{tests as full, DurableWriterCondition};
    let fixture = Fixture::new();
    let (mut store, mut sessions, _session, receipt) = setup(&fixture);
    full::limit_writer_pages(&mut store);
    full::fill(&store);
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    let failed = store
        .commit_app_event_queue(prepared, budget())
        .unwrap_err();
    assert!(
        !matches!(failed, AppEventDeliveryError::CommitUnknown),
        "{failed:?}"
    );
    store.require_writer_healthy().unwrap();
    full::wait_for(&store, DurableWriterCondition::StorageFull);

    full::free(&store);
    full::wait_for(&store, DurableWriterCondition::Writable);
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    let queued = store.commit_app_event_queue(prepared, budget()).unwrap();
    assert_eq!(queued.state, ReceiptState::Queued);
}

fn emit(
    store: &DurableKernelStateStore,
    fixture: &Fixture,
    name: &str,
) -> std::result::Result<AppStateOutcome, crate::durable_state::app_state::AppStateError> {
    let occurred_at = crate::session::unix_epoch_ms();
    store.execute_app_state(
        "local",
        fixture.catalog.clone(),
        AppStateOperation::Emit(Occurrence {
            automation_id: "automation".into(),
            occurrence_id: chariox_app_runtime::app_outbox::occurrence_id(name, occurred_at)
                .unwrap(),
            event_version: 1,
            occurred_at_ms: occurred_at,
            schedule_revision: None,
            payload: serde_json::json!({}),
            invocation: Invocation {
                prompt: "Review the change".into(),
                artifacts: Vec::new(),
            },
        }),
        budget(),
    )
}

/// Copies of an accepted event that wait for delivery, accepted at `at`.
fn fill_waiting(db: &Connection, receipt: &Receipt, prefix: &str, count: usize, at: u64) {
    db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?1)
         INSERT INTO app_outbox(owner_id,installation_id,receipt_id,automation_id,event_version,occurrence_id,event_name,schema_digest,content_digest,automation_revision,accepted_generation,payload_json,invocation_json,accepted_at_ms,expires_at_ms,state,revision,attempts,next_attempt_at_ms,occurred_at_ms,schedule_revision)
         SELECT owner_id,installation_id,?3||i,automation_id,event_version,?3||i,event_name,schema_digest,content_digest,automation_revision,accepted_generation,payload_json,invocation_json,?4,expires_at_ms,'accepted',1,0,next_attempt_at_ms,occurred_at_ms,schedule_revision
         FROM app_outbox,n WHERE receipt_id=?2",
        rusqlite::params![count as i64, receipt.receipt_id, prefix, at as i64],
    )
    .unwrap();
}

fn full_outbox_notices(store: &DurableKernelStateStore, installation: &str) -> usize {
    store
        .app_logs("local", installation, 0, 200)
        .unwrap()
        .iter()
        .filter(|entry| entry.fields["kernel"] == true && entry.fields["outbox_full"] == true)
        .count()
}

#[test]
fn a_full_outbox_refuses_new_events_as_backpressure_and_warns_the_owner_once_per_backlog() {
    use chariox_app_runtime::app_outbox::{OutboxError, MAX_PENDING};
    let fixture = Fixture::new();
    let (store, _sessions, _session, receipt) = setup(&fixture);
    let installation = fixture.catalog.installation_id().to_owned();
    let db = Connection::open(store.path()).unwrap();
    fill_waiting(
        &db,
        &receipt,
        "first-",
        MAX_PENDING - 1,
        receipt.accepted_at_ms,
    );
    let full = |result| {
        matches!(
            result,
            Err(crate::durable_state::app_state::AppStateError::Outbox(
                OutboxError::Full
            ))
        )
    };
    assert!(full(emit(&store, &fixture, "refused")));
    assert_eq!(full_outbox_notices(&store, &installation), 1);
    // A steady refusal loop on the same backlog warns once.
    for attempt in 0..5 {
        assert!(full(emit(&store, &fixture, &format!("again-{attempt}"))));
    }
    assert_eq!(full_outbox_notices(&store, &installation), 1);
    let warned_at = store
        .app_logs("local", &installation, 0, 200)
        .unwrap()
        .into_iter()
        .find(|entry| entry.fields["outbox_full"] == true)
        .unwrap()
        .at_ms;

    // Once that backlog has been delivered, the same event is accepted.
    db.execute(
        "UPDATE app_outbox SET state='delivered', revision=revision+1
         WHERE state IN ('accepted','retryable')",
        [],
    )
    .unwrap();
    assert!(emit(&store, &fixture, "refused").is_ok());

    // A new backlog, all accepted after the last warning, warns again.
    fill_waiting(&db, &receipt, "second-", MAX_PENDING, warned_at + 1);
    assert!(full(emit(&store, &fixture, "refused-again")));
    assert_eq!(full_outbox_notices(&store, &installation), 2);
}

#[test]
fn mp08_mp10_d1_app_fixture_occurrence_to_reviewer_queue_completion_notification() {
    for generator in ["github", "inventory"] {
        d1_opaque_app_fixture(generator);
    }
}
fn d1_opaque_app_fixture(generator: &str) {
    use crate::durable_state::workflow_notifications::{
        self as notification, NotificationOperation, NotificationOutcome, SourceAdmission,
    };
    use crate::local::WorkflowNotificationSource;
    use crate::session::{WorkflowOutputPayload, WorkflowRunStatus};
    let event_name = format!("{generator}_changed");
    let event = event_name.as_str();
    let fixture = Fixture::with_event(
        event,
        serde_json::json!({"type":"object","additionalProperties":false,"properties":{"repo":{"type":"string"},"pr":{"type":"integer"},"head_sha":{"type":"string"},"subject":{"type":"string"},"event_type":{"type":"string"}},"required":["repo","pr","head_sha"]}),
    );
    let store = fixture.open();
    let (mut sessions, session, publication) = workflow();
    let p = sessions
        .resolve_workflow_publication_ref(&session, &publication)
        .unwrap();
    let reviewer = p.workflow_id().to_owned();
    // The reviewer's one node is its exit, the only place a notification starts from.
    let mut state = sessions.get_session(&session).unwrap();
    let node_id = state.workflow(&reviewer).unwrap().nodes()[0]
        .id()
        .to_owned();
    state
        .workflow_mut(&reviewer)
        .unwrap()
        .node_mut(&node_id)
        .unwrap()
        .set_can_complete_workflow_run(true);
    sessions.restore_session(state.clone());
    store
        .persist_workflow_runtime_transition(&state, "D1 fixture")
        .unwrap();
    let w = sessions.resolve_workflow_ref(&session, &reviewer).unwrap();
    let exit = w
        .nodes()
        .iter()
        .find(|node| node.can_complete_workflow_run())
        .unwrap()
        .id()
        .to_owned();
    let source = WorkflowNotificationSource {
        kind: crate::local::NotificationSourceKind::WorkflowExit,
        source_id: "fixture-reviewer-source".into(),
        owner_user_id: "local".into(),
        kernel_id: state.host_daemon_id().into(),
        session_id: session.clone(),
        workflow_id: reviewer.clone(),
        exit_node_id: exit.clone(),
        enabled: true,
        available: true,
        name: "Reviewer".into(),
        exit_ordinal: 0,
        display_name: String::new(),
        options: Vec::new(),
    };
    store
        .notify(NotificationOperation::Register(SourceAdmission {
            source: source.clone(),
            workflow_json: serde_json::to_string(&w).unwrap(),
        }))
        .unwrap();
    // A second workflow consumes the actual completion through the same queue path.
    let consumer = sessions
        .create_workflow(&session, Some("consumer".into()))
        .unwrap();
    let node = sessions
        .add_workflow_node(&session, consumer.id(), "agent")
        .unwrap();
    let endpoint = sessions
        .create_workflow_endpoint(&session, consumer.id(), node.id(), Some("main".into()))
        .unwrap();
    let publication2 = sessions
        .create_workflow_publication(
            &session,
            consumer.id(),
            endpoint.id(),
            Some("default".into()),
            Some("notification".into()),
            Some("event_based".into()),
            None,
            vec![],
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            "local".into(),
        )
        .unwrap();
    store
        .persist_workflow_runtime_transition(
            &sessions.get_session(&session).unwrap(),
            "D1 consumer",
        )
        .unwrap();
    let target = crate::durable_state::notification_target::WorkflowNotificationTarget::resolve(
        &sessions,
        "local",
        &session,
        publication2.id(),
        None,
    )
    .unwrap();
    let subscription = crate::local::WorkflowNotificationSubscription {
        subscription_id: "fixture-consumer-sub".into(),
        source_id: source.source_id.clone(),
        owner_user_id: "local".into(),
        created_by_user_id: "local".into(),
        source_kernel_id: source.kernel_id.clone(),
        target_kernel_id: source.kernel_id.clone(),
        target_kind: crate::local::WorkflowNotificationTargetKind::WorkflowEndpoint,
        session_id: session.clone(),
        workflow_id: consumer.id().into(),
        publication_id: publication2.id().into(),
        endpoint_id: endpoint.id().into(),
        queue_id: target.target().queue_id.clone(),
        source_available: true,
        agent_id: None,
        trigger_id: None,
    };
    store
        .notify(NotificationOperation::Attach {
            subscription,
            target,
        })
        .unwrap();
    let target =
        WorkflowAutomationTarget::resolve(&sessions, "local", &session, &publication, None)
            .unwrap();
    store
        .mutate_app_automation(
            "local",
            fixture.catalog.clone(),
            AppAutomationMutation::Configure {
                previous_target: None,
                automation_id: "github-fixture".into(),
                expected_revision: 0,
                event_name: event.into(),
                target,
                scheduled: false,
            },
            budget(),
        )
        .unwrap();
    let now = crate::session::unix_epoch_ms();
    let occurrence = Occurrence {
        automation_id: "github-fixture".into(),
        occurrence_id: chariox_app_runtime::app_outbox::occurrence_id("pr-873", now).unwrap(),
        event_version: 1,
        occurred_at_ms: now,
        schedule_revision: None,
        payload: serde_json::json!({"repo":"fixture/repo","pr":873,"head_sha":"fixture-sha","subject":format!("{generator}:opaque/873"),"event_type":event}),
        invocation: Invocation {
            prompt: "Review PR 873".into(),
            artifacts: vec![],
        },
    };
    let AppStateOutcome::Receipt(receipt) = store
        .execute_app_state(
            "local",
            fixture.catalog.clone(),
            AppStateOperation::Emit(occurrence),
            budget(),
        )
        .unwrap()
    else {
        panic!()
    };
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    store
        .commit_app_event_queue(prepared.clone(), budget())
        .unwrap();
    sessions.restore_session(prepared.session().clone());
    // Start the reviewer through the ordinary durable queue/dispatch-intent path;
    // the fixture supplies final output without launching a provider process.
    sessions
        .ensure_primary_workflow_runtime_instance(&session)
        .unwrap()
        .unwrap();
    store
        .persist_workflow_runtime_transition(
            &sessions.get_session(&session).unwrap(),
            "D1 reviewer instance",
        )
        .unwrap();
    let ready = Arc::new(
        sessions
            .prepare_durable_workflow_queue_run(&session)
            .unwrap(),
    );
    let run_id = ready.next().unwrap().1.id().to_owned();
    store.commit_workflow_queue_start(ready.clone()).unwrap();
    sessions.restore_session(ready.after().clone());
    let mut state = sessions.get_session(&session).unwrap();
    let run = state.workflow_run_mut(&run_id).unwrap();
    let exit_run = run.add_node_run(crate::session::WorkflowNodeRun::new(
        "exit-run",
        exit,
        "agent",
        0,
        crate::session::WorkflowNodeRunStatus::Completed,
    ));
    run.set_final_output(
        Some(WorkflowOutputPayload::new(
            r#"{"verdict":"approved","review_url":"https://example.test/pr/873"}"#,
            vec![],
        )),
        Some(true),
        None,
        Some(exit_run.id().to_owned()),
    );
    run.set_status(WorkflowRunStatus::Completed);
    store
        .persist_workflow_runtime_transition(&state, "D1 reviewer completed")
        .unwrap();
    sessions.restore_session(state);
    let candidates = store
        .notification_candidates(false, crate::session::unix_epoch_ms(), 8)
        .unwrap();
    assert_eq!(candidates.len(), 1);
    let (sub, env) = candidates.into_iter().next().unwrap();
    assert_eq!(env.display_name, "automation-test");
    assert!(env.output.message().contains("approved"));
    assert!(matches!(
        store
            .notify(NotificationOperation::Accept {
                subscription: sub.clone(),
                envelope: env.clone()
            })
            .unwrap(),
        NotificationOutcome::Ack(crate::local::WorkflowNotificationAck::Accepted)
    ));
    let prepared = notification::PreparedNotification::prepare(&mut sessions, sub, env).unwrap();
    store
        .notify(NotificationOperation::Queue(Box::new(prepared)))
        .unwrap();
    drop(store); // stop the single writer before the fixture removes its state
}

#[tokio::test]
async fn typed_queue_commits_advance_event_sequence_and_wake_parked_snapshot_scheduler() {
    use crate::durable_snapshot::{DurableSnapshotScheduler, DurableSnapshotSources};
    use std::time::Duration;

    let fixture = Fixture::new();
    let (store, mut sessions, session, receipt) = setup(&fixture);
    let scratch_app =
        crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).expect("scratch app");
    let scheduler = DurableSnapshotScheduler::new(
        "local",
        DurableSnapshotSources {
            durable_state: store.clone(),
            sessions: scratch_app.session_state_store(),
            agents: scratch_app.agents().clone(),
            slices: scratch_app.slices(),
            metaagent_events: scratch_app.metaagent_event_store(),
            prompts: scratch_app.prompt_state_owner(),
        },
        1,
    );

    // Drain bootstrap/fixture events so the scheduler starts caught up and parked.
    let initial = scheduler.tick_once().expect("initial tick should succeed");
    assert!(initial.wrote_snapshot);
    let task = tokio::spawn(scheduler.clone().run(Duration::from_millis(20)));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let queries_before_queue = scheduler.tail_query_count();

    // 1. Typed AppEventQueue commit must immediately advance committed_event_sequence
    //    and wake the parked snapshot scheduler to checkpoint.
    let prepared = prepare(&store, &mut sessions, &fixture, &receipt);
    let seq_before_queue = store.committed_event_sequence();
    store
        .commit_app_event_queue(prepared.clone(), budget())
        .expect("app event queue commit should succeed");
    let seq_after_queue = store.committed_event_sequence();
    assert!(
        seq_after_queue > seq_before_queue,
        "AppEventQueue commit must advance committed_event_sequence (before={seq_before_queue}, after={seq_after_queue})"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if store
            .latest_checkpoint_marker_for_owner("local")
            .expect("marker should load")
            .sequence
            >= seq_after_queue
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "parked snapshot scheduler did not wake after AppEventQueue commit"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(scheduler.tail_query_count() > queries_before_queue);

    // Prepare the durable workflow queue start and wait for the intermediate
    // runtime-instance transition to checkpoint so the scheduler is parked again.
    sessions.restore_session(prepared.session().clone());
    sessions
        .ensure_primary_workflow_runtime_instance(&session)
        .unwrap()
        .unwrap();
    store
        .persist_workflow_runtime_transition(
            &sessions.get_session(&session).unwrap(),
            "queue start instance",
        )
        .unwrap();
    let seq_after_instance = store.committed_event_sequence();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if store
            .latest_checkpoint_marker_for_owner("local")
            .expect("marker should load")
            .sequence
            >= seq_after_instance
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "snapshot scheduler did not catch up before WorkflowQueueStart"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    let queries_before_start = scheduler.tail_query_count();

    // 2. Typed WorkflowQueueStart commit must immediately advance
    //    committed_event_sequence and wake the parked snapshot scheduler.
    let ready = Arc::new(
        sessions
            .prepare_durable_workflow_queue_run(&session)
            .expect("queue run should prepare"),
    );
    let seq_before_start = store.committed_event_sequence();
    store
        .commit_workflow_queue_start(ready)
        .expect("workflow queue start commit should succeed");
    let seq_after_start = store.committed_event_sequence();
    assert!(
        seq_after_start > seq_before_start,
        "WorkflowQueueStart commit must advance committed_event_sequence (before={seq_before_start}, after={seq_after_start})"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if store
            .latest_checkpoint_marker_for_owner("local")
            .expect("marker should load")
            .sequence
            >= seq_after_start
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "parked snapshot scheduler did not wake after WorkflowQueueStart commit"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(scheduler.tail_query_count() > queries_before_start);

    task.abort();
    let _ = task.await;
    drop(store);
}
