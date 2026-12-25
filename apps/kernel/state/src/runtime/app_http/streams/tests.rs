use super::*;
use bytes::Bytes;
use std::{
    future::Future,
    sync::atomic::{AtomicUsize, Ordering},
    task::Poll,
};
use tokio::{sync::oneshot, time::timeout};
pub mod support;
use support::*;

#[test]
fn drain_waits_for_writer_jobs_to_release_native_worker_pins() {
    for reject in [true, false] {
        held_writer_job(reject);
    }
}

fn held_writer_job(reject: bool) {
    let mut fixture = Fixture::new();
    let group = fixture.group();
    let admission = Arc::new(tokio::sync::Semaphore::new(1));
    let cancellation = fixture.runtime.block_on(Cancellation::new());
    let command = super::super::decode::command(
        "http.open",
        serde_json::json!({"url":"https://api.example.com/fixture", "method":"POST",
            "headers":[], "hasBody":false}),
    )
    .unwrap();
    let (job, reply) = group
        .job(
            &fixture.policy,
            command,
            budget(),
            Instant::now() + WAIT,
            cancellation.token.clone(),
            admission.clone().try_acquire_owned().unwrap(),
            &|_, _| Err(HttpError::ProtectedEffect),
            &fixture.accounts(),
        )
        .unwrap();
    fixture.shutdown();
    assert!(fixture.observed.was_reaped());
    assert!(!fixture.observed.lease_was_dropped());
    fixture.runtime.block_on(async {
        let mut joining = Box::pin(group.join());
        std::future::poll_fn(|cx| {
            assert!(joining.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert_eq!(admission.available_permits(), 0);
        if reject {
            job.reject(HttpError::Cancelled);
            assert!(matches!(reply.await.unwrap(), Err(HttpError::Cancelled)));
        } else {
            drop(job);
            assert!(reply.await.is_err());
        }
        timeout(WAIT, joining).await.unwrap();
        cancellation.close().await;
    });
    drop(group);
    assert!(fixture.observed.lease_was_dropped());
    assert_eq!(admission.available_permits(), 1);
    assert!(fixture.limits.acquire("alice", "installed").is_ok());
}

#[test]
fn drain_before_first_task_poll_never_starts_an_exchange() {
    let fixture = Fixture::new();
    let idle = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let group = fixture.group_on(idle.handle().clone());
    let invoked = Arc::new(AtomicUsize::new(0));
    let observed = invoked.clone();
    let id = fixture
        .start(
            group.prepare(fixture.target(), false).unwrap(),
            &budget(),
            move |_, _, _, _, _, _| async move {
                observed.fetch_add(1, Ordering::AcqRel);
                Ok(())
            },
        )
        .unwrap();
    group.begin_draining();
    idle.block_on(async {
        timeout(WAIT, group.join()).await.unwrap();
    });
    assert_eq!(invoked.load(Ordering::Acquire), 0);
    assert!(matches!(group.entry(&id), Err(HttpError::Cancelled)));
    assert!(fixture.limits.acquire("alice", "installed").is_ok());
}

#[test]
fn pending_starts_are_bounded_and_cannot_rebind_another_catalog() {
    let mut fixture = Fixture::new();
    let group = fixture.group();
    let foreign = Fixture::new();
    assert!(matches!(
        group.prepare(foreign.target(), false),
        Err(HttpError::Provenance)
    ));
    let mut pending = (0..4)
        .map(|_| group.prepare(fixture.target(), false).unwrap())
        .collect::<Vec<_>>();
    assert!(matches!(
        group.prepare(fixture.target(), false),
        Err(HttpError::Busy)
    ));
    assert!(group.0.state.lock().unwrap().entries.is_empty());
    drop(pending.pop());
    let pending_again = group.prepare(fixture.target(), false).unwrap();
    fixture.shutdown();
    assert!(fixture.observed.was_reaped());
    assert!(!fixture.observed.lease_was_dropped());
    drop(pending_again);
    drop(pending);
    fixture.runtime.block_on(group.join());
    drop(group);
    assert!(fixture.observed.lease_was_dropped());
}

#[test]
fn writer_rechecks_expiry_cancellation_generation_and_unchanged_generation_revocation() {
    use crate::durable_state::{app_publishers::AppPublisherMutation, apps::AppRegistryMutation};
    use chariox_app_runtime::publisher_trust::TrustDecision;
    let fixture = Fixture::new();
    let group = fixture.group();
    let invoked = Arc::new(AtomicUsize::new(0));
    let mut expired = group.prepare(fixture.target(), false).unwrap();
    Arc::get_mut(&mut expired.entry).unwrap().deadline = Instant::now();
    let count = invoked.clone();
    assert!(matches!(
        fixture.start(expired, &budget(), move |_, _, _, _, _, _| async move {
            count.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }),
        Err(HttpError::Deadline)
    ));
    for budget in [
        AppOperationBudget::fixture(Instant::now(), || false),
        AppOperationBudget::fixture(Instant::now() + WAIT, || true),
    ] {
        let count = invoked.clone();
        assert!(matches!(
            fixture.start(
                group.prepare(fixture.target(), false).unwrap(),
                &budget,
                move |_, _, _, _, _, _| async move {
                    count.fetch_add(1, Ordering::AcqRel);
                    Ok(())
                }
            ),
            Err(HttpError::Cancelled)
        ));
    }
    let pending = group.prepare(fixture.target(), false).unwrap();
    fixture
        .store
        .mutate_app_publisher(
            "alice",
            AppPublisherMutation::Revoke {
                publisher_id: "com.example".into(),
                key_id: "state-key".into(),
                expected_revision: 1,
                decision: TrustDecision {
                    decision_id: "http-revoke".into(),
                    authority_ref: "kernel-fixture".into(),
                },
                now_ms: 20,
            },
        )
        .unwrap();
    assert_eq!(
        fixture
            .store
            .get_app_installation("alice", "installed")
            .unwrap()
            .generation,
        1
    );
    let count = invoked.clone();
    assert!(matches!(
        fixture.start(pending, &budget(), move |_, _, _, _, _, _| async move {
            count.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }),
        Err(HttpError::Provenance)
    ));
    fixture.runtime.block_on(group.join());
    drop(group);
    let fixture = Fixture::new();
    let group = fixture.group();
    let pending = group.prepare(fixture.target(), false).unwrap();
    fixture
        .store
        .mutate_app_installation(
            "alice",
            AppRegistryMutation::Uninstall {
                installation_id: "installed".into(),
                expected_generation: 1,
                now_ms: 20,
            },
        )
        .unwrap();
    let count = invoked.clone();
    assert!(matches!(
        fixture.start(pending, &budget(), move |_, _, _, _, _, _| async move {
            count.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }),
        Err(HttpError::Provenance)
    ));
    assert_eq!(invoked.load(Ordering::Acquire), 0);
    fixture.runtime.block_on(group.join());
}

#[test]
fn a_publisher_revoked_while_a_response_streams_fails_the_next_read_and_stops_the_socket() {
    use crate::{
        durable_state::app_publishers::AppPublisherMutation, runtime::app_http::decode::Command,
    };
    use chariox_app_runtime::publisher_trust::TrustDecision;
    let fixture = Fixture::new();
    let group = fixture.group();
    let (stopped, socket_stopped) = oneshot::channel();
    let id = fixture
        .start(
            group.prepare(fixture.target(), false).unwrap(),
            &budget(),
            move |_, _, exchange, mut stop, lease, _| async move {
                let _lease = lease;
                let (_upload, headers, chunks) = exchange.fixture_parts();
                headers.send(Ok(head())).unwrap();
                chunks.send(Ok(Bytes::from_static(b"first"))).await.unwrap();
                // Still streaming: only a stop ends this socket task.
                super::super::cancelled(&mut stop).await;
                let _ = stopped.send(());
                Err(HttpError::Cancelled)
            },
        )
        .unwrap();
    // The open stream holds one of the installation's leases; take the rest.
    let others = (0..3)
        .map(|_| fixture.limits.acquire("alice", "installed").unwrap())
        .collect::<Vec<_>>();
    assert!(matches!(
        fixture.limits.acquire("alice", "installed"),
        Err(HttpError::Busy)
    ));
    fixture.runtime.block_on(async {
        let cancellation = Cancellation::new().await;
        let head = fixture
            .operate(
                &group,
                Command::Headers(id.clone()),
                cancellation.token.clone(),
            )
            .await
            .unwrap();
        assert_eq!(head["status"], 200);
        let first = fixture
            .operate(
                &group,
                Command::Read(id.clone()),
                cancellation.token.clone(),
            )
            .await
            .unwrap();
        assert_eq!(first["chunkBase64"], "Zmlyc3Q=");
        fixture
            .store
            .mutate_app_publisher(
                "alice",
                AppPublisherMutation::Revoke {
                    publisher_id: "com.example".into(),
                    key_id: "state-key".into(),
                    expected_revision: 1,
                    decision: TrustDecision {
                        decision_id: "http-revoke-mid-flight".into(),
                        authority_ref: "kernel-fixture".into(),
                    },
                    now_ms: 20,
                },
            )
            .unwrap();
        // The open stream's authority was the installation's trusted catalog.
        // Its next operation fails the writer fence and stops the socket task.
        assert!(matches!(
            fixture
                .operate(
                    &group,
                    Command::Read(id.clone()),
                    cancellation.token.clone()
                )
                .await,
            Err(HttpError::Provenance)
        ));
        timeout(WAIT, socket_stopped).await.unwrap().unwrap();
        assert!(group.entry(&id).is_err());
        timeout(WAIT, group.join()).await.unwrap();
        cancellation.close().await;
    });
    // Stopping the socket released exactly the stream's lease.
    let released = fixture.limits.acquire("alice", "installed").unwrap();
    assert!(matches!(
        fixture.limits.acquire("alice", "installed"),
        Err(HttpError::Busy)
    ));
    drop((released, others));
}

#[test]
fn unread_full_response_retains_capacity_and_eof_cannot_hide_task_failure() {
    let fixture = Fixture::new();
    let group = fixture.group();
    let pending = group.prepare(fixture.target(), false).unwrap();
    let id = fixture
        .start(pending, &budget(), |_, _, exchange, _, _, _| async move {
            let (_, headers, chunks) = exchange.fixture_parts();
            headers.send(Ok(head())).unwrap();
            chunks.send(Ok(Bytes::from_static(b"first"))).await.unwrap();
            chunks
                .send(Ok(Bytes::from_static(b"second")))
                .await
                .unwrap();
            // A full queue cannot accept an extra error frame. EOF must consult the
            // actual retained task result, not report a successful body completion.
            assert!(chunks.try_send(Err(HttpError::Network)).is_err());
            Err(HttpError::Network)
        })
        .unwrap();
    let other = (0..3)
        .map(|_| group.prepare(fixture.target(), false).unwrap())
        .collect::<Vec<_>>();
    fixture.runtime.block_on(async {
        let cancellation = Cancellation::new().await;
        let mut complete = group.entry(&id).unwrap().completed.clone();
        timeout(WAIT, async {
            loop {
                if complete.borrow_and_update().is_some() {
                    break;
                }
                complete.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(matches!(
            group.prepare(fixture.target(), false),
            Err(HttpError::Busy)
        ));
        assert_eq!(
            group
                .headers(&id, Instant::now() + WAIT, cancellation.token.clone())
                .await
                .unwrap()
                .unwrap()
                .status,
            200
        );
        for expected in [b"first".as_slice(), b"second".as_slice()] {
            let ReadResult::Chunk(bytes) = group
                .read(&id, Instant::now() + WAIT, cancellation.token.clone())
                .await
                .unwrap()
            else {
                panic!("expected preserved response chunk");
            };
            assert_eq!(bytes.as_ref(), expected);
        }
        assert!(matches!(
            group
                .read(&id, Instant::now() + WAIT, cancellation.token.clone())
                .await,
            Err(HttpError::Network)
        ));
        assert!(matches!(group.entry(&id), Err(HttpError::Invalid)));
        timeout(WAIT, group.join()).await.unwrap();
        cancellation.close().await;
    });
    drop(other);
    assert!(fixture.limits.acquire("alice", "installed").is_ok());
}

#[test]
fn drain_cancels_immediately_but_retains_tasks_and_a_cancelled_join_can_resume() {
    let mut fixture = Fixture::new();
    let group = fixture.group();
    let (started, start) = oneshot::channel();
    let (stopped, stop) = oneshot::channel();
    let (release, cleanup) = oneshot::channel();
    let id = fixture
        .start(
            group.prepare(fixture.target(), false).unwrap(),
            &budget(),
            move |_, _, exchange, mut cancellation, lease, _| async move {
                let _ports = exchange;
                let _lease = lease;
                started.send(()).unwrap();
                super::super::cancelled(&mut cancellation).await;
                stopped.send(()).unwrap();
                cleanup.await.unwrap();
                Err(HttpError::Cancelled)
            },
        )
        .unwrap();
    let others = (0..3)
        .map(|_| fixture.limits.acquire("alice", "installed").unwrap())
        .collect::<Vec<_>>();
    fixture.runtime.block_on(async {
        timeout(WAIT, start).await.unwrap().unwrap();
        group.begin_draining();
        assert!(matches!(group.entry(&id), Err(HttpError::Cancelled)));
        timeout(WAIT, stop).await.unwrap().unwrap();
        assert!(matches!(
            fixture.limits.acquire("alice", "installed"),
            Err(HttpError::Busy)
        ));
        let mut joining = Box::pin(group.join());
        std::future::poll_fn(|cx| {
            assert!(joining.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(joining);
    });
    fixture.shutdown();
    assert!(fixture.observed.was_reaped());
    assert!(!fixture.observed.lease_was_dropped());
    release.send(()).unwrap();
    fixture.runtime.block_on(async {
        timeout(WAIT, group.join()).await.unwrap();
    });
    assert!(fixture.limits.acquire("alice", "installed").is_ok());
    drop(others);
    drop(group);
    assert!(fixture.observed.lease_was_dropped());
}

#[test]
fn concurrent_reads_and_writes_are_bounded_and_interrupted_upload_is_never_replayed() {
    let fixture = Fixture::new();
    let group = fixture.group();
    let id = fixture
        .start(
            group.prepare(fixture.target(), true).unwrap(),
            &budget(),
            |_, _, exchange, stopped, _, _| async move {
                let _ports = exchange; // Hold both real queues without consuming upload.
                wait_stopped(stopped).await
            },
        )
        .unwrap();
    fixture.runtime.block_on(async {
        let mut cancellation = Cancellation::new().await;
        for _ in 0..2 {
            group
                .write(
                    &id,
                    Bytes::from_static(b"accepted"),
                    false,
                    Instant::now() + WAIT,
                    cancellation.token.clone(),
                )
                .await
                .unwrap();
        }
        let mut reading =
            Box::pin(group.read(&id, Instant::now() + WAIT, cancellation.token.clone()));
        std::future::poll_fn(|cx| {
            assert!(reading.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert!(matches!(
            group
                .headers(&id, Instant::now() + WAIT, cancellation.token.clone())
                .await,
            Err(HttpError::Busy)
        ));
        drop(reading);
        let mut writing = Box::pin(group.write(
            &id,
            Bytes::from_static(b"blocked"),
            true,
            Instant::now() + WAIT,
            cancellation.token.clone(),
        ));
        std::future::poll_fn(|cx| {
            assert!(writing.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert!(matches!(
            group
                .write(
                    &id,
                    Bytes::from_static(b"parallel"),
                    false,
                    Instant::now() + WAIT,
                    cancellation.token.clone()
                )
                .await,
            Err(HttpError::Busy)
        ));
        cancellation.cancel().await;
        assert_eq!(writing.await, Err(HttpError::Cancelled));
        assert!(matches!(
            group
                .write(
                    &id,
                    Bytes::from_static(b"retry"),
                    false,
                    Instant::now() + WAIT,
                    cancellation.token.clone()
                )
                .await,
            Err(HttpError::Invalid)
        ));
        timeout(WAIT, group.join()).await.unwrap();
        cancellation.close().await;
    });
}

#[test]
fn an_approval_is_spent_durably_only_by_an_admitted_start_and_only_once() {
    use crate::durable_state::app_validations::{
        canonical, EffectReceipt, ValidationCommand, ValidationOperation, ValidationState,
    };
    let fixture = Fixture::new();
    let group = fixture.group();
    let (parameters, digest) = canonical(&serde_json::json!({"amount": 5}));
    fixture
        .store
        .app_validation(ValidationCommand::Create(ValidationOperation {
            operation_id: "op".into(),
            owner: "alice".into(),
            installation: fixture.catalog.installation_id().into(),
            generation: fixture.catalog.generation(),
            action: "send".into(),
            parameters,
            digest: digest.clone(),
            state: ValidationState::Pending,
            expires_ms: u64::MAX / 4,
            callers: "[]".into(),
        }))
        .unwrap();
    fixture
        .store
        .app_validation(ValidationCommand::Decide {
            operation_id: "op".into(),
            approved: true,
            now_ms: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let receipt = EffectReceipt {
        owner: "alice".into(),
        installation: fixture.catalog.installation_id().into(),
        generation: fixture.catalog.generation(),
        action: "send".into(),
        operation_id: "op".into(),
        digest,
    };
    let state = || {
        fixture
            .store
            .app_validation_status("alice", fixture.catalog.installation_id(), "op")
            .unwrap()
            .unwrap()
            .state
    };
    let invoked = Arc::new(AtomicUsize::new(0));
    let run = |count: Arc<AtomicUsize>| {
        move |_, _, _, _, _, _| async move {
            count.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
    };
    // A start refused by local admission spends nothing.
    let mut expired = group.prepare(fixture.target(), false).unwrap();
    Arc::get_mut(&mut expired.entry).unwrap().deadline = Instant::now();
    assert!(matches!(
        fixture.start_spending(expired, &budget(), Some(&receipt), run(invoked.clone())),
        Err(HttpError::Deadline)
    ));
    assert_eq!(state(), ValidationState::Approved);
    // An admitted start spends it, durably despite the writer's rollback.
    fixture
        .start_spending(
            group.prepare(fixture.target(), false).unwrap(),
            &budget(),
            Some(&receipt),
            run(invoked.clone()),
        )
        .unwrap();
    assert_eq!(state(), ValidationState::Consumed);
    // A replay is refused before any task exists.
    assert!(matches!(
        fixture.start_spending(
            group.prepare(fixture.target(), false).unwrap(),
            &budget(),
            Some(&receipt),
            run(invoked.clone()),
        ),
        Err(HttpError::ValidationRequired)
    ));
    assert_eq!(group.0.state.lock().unwrap().entries.len(), 1);
}

#[test]
fn graphql_stream_buffers_authorizes_and_refuses_before_vault_or_network() {
    use crate::durable_state::app_accounts::{AccountBinding, AccountCommand};
    use crate::runtime::app_http::{
        account::{AccountVault, Accounts},
        decode::{Command, Open},
        fixture::{FixedNetwork, NetworkFixture},
        policy::fixture_graphql_account_policy,
    };
    use chariox_app_package::RouteSafety;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Semaphore;
    use zeroize::Zeroizing;

    struct CountingVault {
        reads: AtomicUsize,
    }
    impl AccountVault for CountingVault {
        fn authorization(&self, _: &str, _: &str) -> Result<Zeroizing<String>> {
            self.reads.fetch_add(1, Ordering::AcqRel);
            Ok(Zeroizing::new("Bearer ghp_StreamTest".into()))
        }
    }

    let mut fixture = Fixture::new();
    let group = fixture.group();
    let network = NetworkFixture::new(FixedNetwork::Echo);
    group.fixture_network(network.clone());
    let policy = fixture_graphql_account_policy(fixture.catalog.app_catalog().clone());
    let installation = fixture.catalog.installation_id().to_owned();
    let vault = Arc::new(CountingVault {
        reads: AtomicUsize::new(0),
    });

    let bind = |allow: RouteSafety| {
        fixture
            .store
            .app_account_command(AccountCommand::Bind {
                owner: "alice".into(),
                installation: installation.clone(),
                binding: AccountBinding::http(
                    "work".into(),
                    "github".into(),
                    "entry-work".into(),
                    allow,
                    1,
                ),
            })
            .unwrap();
    };

    let run_graphql = |payload: Vec<u8>| -> Result<(u16, Vec<u8>)> {
        let accounts = Accounts {
            store: &fixture.store,
            owner: "alice",
            installation: &installation,
            vault: Arc::clone(&vault) as Arc<dyn AccountVault>,
        };
        let admission = Arc::new(Semaphore::new(4));
        let permit = admission.clone().try_acquire_owned().unwrap();
        let command = Command::Open(Open {
            url: "https://api.github.com/graphql".into(),
            method: "POST".into(),
            headers: vec![("content-type".into(), "application/json".into())],
            has_body: true,
            connection: Some("account:work".into()),
            operation: None,
        });
        fixture.runtime.block_on(async {
            let cancellation = Cancellation::new().await;
            let (job, open_rx) = group.job(
                &policy,
                command,
                budget(),
                Instant::now() + WAIT,
                cancellation.token.clone(),
                permit,
                &|_, _| Err(HttpError::ValidationRequired),
                &accounts,
            )?;
            use crate::durable_state::app_http::DurableStoreAppHttpExt as _;
            fixture.store.enqueue_app_http(job);
            let reply = timeout(WAIT, open_rx).await.unwrap().unwrap()?;
            let (value, mut guard) = reply.into_publication();
            let stream_id = value["streamId"].as_str().unwrap().to_owned();
            if let Some(guard) = guard.as_mut() {
                guard.published();
            }
            drop(guard);

            // Stream the body in CHUNK_BYTES-bounded slices (and split small payloads in two)
            // so both multi-chunk small requests and >64 KiB GraphQL bodies are exercised.
            let chunks: Vec<&[u8]> = if payload.len() <= super::super::CHUNK_BYTES {
                let split = payload.len() / 2;
                if split > 0 {
                    vec![&payload[..split], &payload[split..]]
                } else {
                    vec![&payload[..]]
                }
            } else {
                payload.chunks(super::super::CHUNK_BYTES).collect()
            };
            let last_idx = chunks.len().saturating_sub(1);
            for (idx, chunk) in chunks.into_iter().enumerate() {
                group
                    .write(
                        &stream_id,
                        bytes::Bytes::copy_from_slice(chunk),
                        idx == last_idx,
                        Instant::now() + WAIT,
                        cancellation.token.clone(),
                    )
                    .await?;
            }

            let head = group
                .headers(
                    &stream_id,
                    Instant::now() + WAIT,
                    cancellation.token.clone(),
                )
                .await;
            let mut echoed = Vec::new();
            if head.is_ok() {
                loop {
                    match group
                        .read(
                            &stream_id,
                            Instant::now() + WAIT,
                            cancellation.token.clone(),
                        )
                        .await
                    {
                        Ok(ReadResult::Chunk(bytes)) => echoed.extend_from_slice(&bytes),
                        Ok(ReadResult::Pending) => continue,
                        Ok(ReadResult::End) => break,
                        Err(err) => {
                            let _ = group.cancel(&stream_id);
                            cancellation.close().await;
                            return Err(err);
                        }
                    }
                }
            }
            let _ = group.cancel(&stream_id);
            cancellation.close().await;
            head.map(|head| (head.expect("headers resolved").status, echoed))
        })
    };

    let read_body = serde_json::to_vec(&json!({
        "query": "query { repository(owner: \"o\", name: \"r\") { id } }"
    }))
    .unwrap();
    let write_body = serde_json::to_vec(&json!({
        "query": "mutation { removeLabelsFromLabelable(input: {}) { clientMutationId } }"
    }))
    .unwrap();
    let delete_body = serde_json::to_vec(&json!({
        "query": "mutation { updateRefs(input: {}) { clientMutationId } }"
    }))
    .unwrap();
    let aliased_delete = serde_json::to_vec(&json!({
        "query": "mutation { safe: updateRefs(input: {}) { clientMutationId } }"
    }))
    .unwrap();
    let fragment_delete = serde_json::to_vec(&json!({
        "query": "mutation { ...Del } fragment Del on Mutation { updateRefs(input: {}) { clientMutationId } }"
    }))
    .unwrap();
    let mixed_body = serde_json::to_vec(&json!({
        "query": "mutation { removeLabelsFromLabelable(input: {}) { clientMutationId } updateRefs(input: {}) { clientMutationId } }"
    }))
    .unwrap();

    // Write-only binding: refuses every destructive path with 0 Vault reads and 0 network uploads.
    bind(RouteSafety::Write);
    for denied in [&delete_body, &aliased_delete, &fragment_delete, &mixed_body] {
        assert_eq!(
            run_graphql(denied.clone()),
            Err(HttpError::AccountNotAllowed)
        );
    }
    assert_eq!(run_graphql(b"not-json".to_vec()), Err(HttpError::Invalid));
    assert_eq!(
        run_graphql(
            serde_json::to_vec(&json!({
                "query": "mutation { deleteRepository(input: {}) { clientMutationId } }"
            }))
            .unwrap()
        ),
        Err(HttpError::RouteNotDeclared)
    );
    assert_eq!(vault.reads.load(Ordering::Acquire), 0);
    assert_eq!(network.uploaded.load(Ordering::Acquire), 0);

    // Ordinary write mutation passes on write-only binding and uploads the exact verified bytes.
    assert_eq!(
        run_graphql(write_body.clone()),
        Ok((200, b"reply".to_vec()))
    );
    assert_eq!(vault.reads.load(Ordering::Acquire), 1);
    assert_eq!(network.uploaded.load(Ordering::Acquire), write_body.len());

    // A >64 KiB (100 KiB) authorized GraphQL request (e.g. large variables object) must replay
    // in CHUNK_BYTES-bounded frames without tripping UploadBody::poll_frame's chunk limit.
    let large_write_body = serde_json::to_vec(&json!({
        "query": "mutation($pad: String!) { removeLabelsFromLabelable(input: { clientMutationId: $pad }) { clientMutationId } }",
        "variables": { "pad": "x".repeat(100 * 1024) }
    }))
    .unwrap();
    assert!(large_write_body.len() > super::super::CHUNK_BYTES);
    assert!(large_write_body.len() <= super::super::graphql::MAX_GRAPHQL_BODY_BYTES);
    let uploaded_before_large = network.uploaded.load(Ordering::Acquire);
    assert_eq!(
        run_graphql(large_write_body.clone()),
        Ok((200, b"reply".to_vec()))
    );
    assert_eq!(
        network.uploaded.load(Ordering::Acquire) - uploaded_before_large,
        large_write_body.len()
    );

    // Plain query passes on read-only binding.
    bind(RouteSafety::Read);
    assert_eq!(run_graphql(read_body.clone()), Ok((200, b"reply".to_vec())));
    assert_eq!(
        run_graphql(write_body.clone()),
        Err(HttpError::AccountNotAllowed)
    );

    // Destructive binding allows updateRefs and uploads the exact verified bytes.
    bind(RouteSafety::Destructive);
    let uploaded_before = network.uploaded.load(Ordering::Acquire);
    assert_eq!(
        run_graphql(delete_body.clone()),
        Ok((200, b"reply".to_vec()))
    );
    assert_eq!(
        network.uploaded.load(Ordering::Acquire) - uploaded_before,
        delete_body.len()
    );

    fixture.runtime.block_on(async {
        timeout(WAIT, group.join()).await.unwrap();
    });
    fixture.shutdown();
}
