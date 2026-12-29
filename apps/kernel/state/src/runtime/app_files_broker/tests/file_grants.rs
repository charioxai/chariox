// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! `files.import` of a user-selected grant through the actual worker peer,
//! durable writer and private data root.
use super::*;
use crate::durable_state::app_file_grants::{FileGrantCommand, FilePick, GrantedFile, PickState};
use crate::runtime::app_file_grant_broker::AppFileGrantBroker;
use chariox_app_runtime::worker_peer::{Broker, BrokerFuture};

struct GrantDelegate(AppFileGrantBroker);
impl Broker for GrantDelegate {
    fn handle(&self, request: BrokerRequest) -> BrokerFuture {
        let service = self.0.clone();
        Box::pin(async move { service.dispatch(request).await })
    }
}

fn broker(fixture: &Fixture, user_selected: bool) -> Arc<dyn Broker> {
    Arc::new(GrantDelegate(AppFileGrantBroker::fixture(
        fixture.store.clone(),
        "alice".into(),
        fixture.catalog.clone(),
        fixture.admission.clone(),
        fixture.data(),
        user_selected,
    )))
}

#[test]
fn a_granted_file_imports_once_into_private_data_and_only_with_the_capability() {
    let fixture = Fixture::new(Mode::Ready);
    fixture.runtime.block_on(async {
        let mut denied = TestPeer::start_with(broker(&fixture, false));
        denied
            .send("denied", "host.pick_file", serde_json::json!({}))
            .await;
        assert_eq!(
            denied.response().await.1.unwrap_err().code,
            "CAPABILITY_REQUIRED"
        );
        denied.close().await;

        let mut peer = TestPeer::start_with(broker(&fixture, true));
        peer.send(
            "pick",
            "host.pick_file",
            serde_json::json!({"accept": [".md"], "multiple": false}),
        )
        .await;
        let pick = peer.response().await.1.unwrap();
        assert_eq!(pick["state"], "pending");
        let operation = pick["operationId"].as_str().unwrap().to_owned();
        for params in [
            serde_json::json!({"accept": ["md"]}),
            serde_json::json!({"accept": [".md"], "path": "/etc"}),
        ] {
            peer.send("bad", "host.pick_file", params).await;
            assert_eq!(
                peer.response().await.1.unwrap_err().code,
                "INVALID_ARGUMENT"
            );
        }

        // The owner answers in the trusted prompt.
        let store = fixture.store.clone();
        let answered = operation.clone();
        let granted = tokio::task::spawn_blocking(move || {
            store.app_file_grant(FileGrantCommand::Grant {
                owner: "alice".into(),
                operation_id: answered,
                files: vec![GrantedFile {
                    name: "notes.md".into(),
                    contents: b"# Notes".to_vec(),
                }],
                now_ms: crate::session::unix_epoch_ms(),
            })
        })
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(granted.state, PickState::Granted);
        peer.send(
            "status",
            "host.pick_file_status",
            serde_json::json!({"operationId": operation}),
        )
        .await;
        let status = peer.response().await.1.unwrap();
        assert_eq!(status["state"], "granted");
        assert_eq!(status["grantIds"], serde_json::json!(granted.grants));

        // A destination the App may not name is its own error; a copy that
        // cannot be written (here its parent directory is missing, as a
        // full data volume would refuse it) did not complete. Neither spends
        // the grant.
        for (destination, code) in [
            ("../fixture-file", "INVALID_ARGUMENT"),
            ("missing/fixture-file", "APP_FILE_UNAVAILABLE"),
        ] {
            peer.send(
                "unwritten",
                "files.import",
                serde_json::json!({"grantId": granted.grants[0], "destination": destination}),
            )
            .await;
            assert_eq!(peer.response().await.1.unwrap_err().code, code);
        }
        let import =
            serde_json::json!({"grantId": granted.grants[0], "destination": "fixture-file"});
        peer.send("import", "files.import", import.clone()).await;
        assert_eq!(
            peer.response().await.1.unwrap(),
            serde_json::json!({"bytesWritten": 7, "name": "notes.md"})
        );
        peer.send("again", "files.import", import).await;
        assert_eq!(peer.response().await.1.unwrap_err().code, "NOT_FOUND");
        peer.close().await;
    });
    assert_eq!(
        fixture.observed.private_file().unwrap(),
        Some(b"# Notes".to_vec())
    );
}

#[test]
fn a_grant_chosen_for_an_earlier_release_imports_after_the_update() {
    let fixture = Fixture::new(Mode::Ready);
    let store = fixture.store.clone();
    // The pick was made by the release before this one.
    store
        .app_file_grant(FileGrantCommand::Create(FilePick {
            operation_id: "before-update".into(),
            owner: "alice".into(),
            installation: fixture.catalog.installation_id().into(),
            generation: fixture.catalog.generation() - 1,
            accept: Vec::new(),
            multiple: false,
            state: PickState::Pending,
            expires_ms: u64::MAX / 2,
            grants: Vec::new(),
        }))
        .unwrap();
    let granted = store
        .app_file_grant(FileGrantCommand::Grant {
            owner: "alice".into(),
            operation_id: "before-update".into(),
            files: vec![GrantedFile {
                name: "plan.md".into(),
                contents: b"# Plan".to_vec(),
            }],
            now_ms: crate::session::unix_epoch_ms(),
        })
        .unwrap()
        .unwrap();
    fixture.runtime.block_on(async {
        let mut peer = TestPeer::start_with(broker(&fixture, true));
        peer.send(
            "status",
            "host.pick_file_status",
            serde_json::json!({"operationId": "before-update"}),
        )
        .await;
        let status = peer.response().await.1.unwrap();
        assert_eq!(status["state"], "granted");
        assert_eq!(status["grantIds"], serde_json::json!(granted.grants));
        peer.send(
            "import",
            "files.import",
            serde_json::json!({"grantId": granted.grants[0], "destination": "fixture-file"}),
        )
        .await;
        assert_eq!(
            peer.response().await.1.unwrap(),
            serde_json::json!({"bytesWritten": 6, "name": "plan.md"})
        );
        peer.close().await;
    });
    assert_eq!(
        fixture.observed.private_file().unwrap(),
        Some(b"# Plan".to_vec())
    );
}

#[test]
fn another_installations_pick_is_not_visible() {
    let fixture = Fixture::new(Mode::Ready);
    let store = fixture.store.clone();
    store
        .app_file_grant(FileGrantCommand::Create(FilePick {
            operation_id: "foreign".into(),
            owner: "alice".into(),
            installation: "someone-else".into(),
            generation: fixture.catalog.generation(),
            accept: Vec::new(),
            multiple: false,
            state: PickState::Pending,
            expires_ms: u64::MAX / 2,
            grants: Vec::new(),
        }))
        .unwrap();
    fixture.runtime.block_on(async {
        let mut peer = TestPeer::start_with(broker(&fixture, true));
        peer.send(
            "status",
            "host.pick_file_status",
            serde_json::json!({"operationId": "foreign"}),
        )
        .await;
        assert_eq!(peer.response().await.1.unwrap_err().code, "NOT_FOUND");
        peer.close().await;
    });
}

#[test]
fn an_export_saves_straight_to_downloads_for_person_or_agent_and_refuses_unsolicited() {
    use chariox_app_runtime::worker_peer::BrokerCancellation;

    let fixture = Fixture::new(Mode::Ready);
    let downloads = crate::test_support::TestTempDir::new("chariox-r2248-export-downloads");
    struct EnvVarGuard {
        key: &'static str,
        previous: Option<std::ffi::OsString>,
    }
    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match &self.previous {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }
    let _downloads_env = EnvVarGuard {
        key: "CHARIOX_DOWNLOADS_DIR",
        previous: std::env::var_os("CHARIOX_DOWNLOADS_DIR"),
    };
    std::env::set_var("CHARIOX_DOWNLOADS_DIR", downloads.path());
    fixture.runtime.block_on(async {
        let mut peer = TestPeer::start(fixture.service());
        peer.replace("write", b"# Plan").await;
        peer.response().await.1.unwrap();
        peer.close().await;

        let service = AppFileGrantBroker::fixture(
            fixture.store.clone(),
            "alice".into(),
            fixture.catalog.clone(),
            fixture.admission.clone(),
            fixture.data(),
            true,
        );
        let call = |path: &str, callers: Vec<serde_json::Value>| {
            let service = service.clone();
            let path = path.to_owned();
            async move {
                let (_signal, cancellation) = BrokerCancellation::fixture();
                service
                    .dispatch(BrokerRequest {
                        id: "export".into(),
                        method: "files.export".into(),
                        params: serde_json::json!({"path": path}),
                        deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(10),
                        cancellation,
                        callers,
                        open_calls: Vec::new(),
                    })
                    .await
            }
        };

        // Unsolicited / background calls are refused without creating a card or writing a file.
        for callers in [
            Vec::new(),
            vec![serde_json::json!({"kind": "background", "id": "schedule"})],
        ] {
            let err = call("fixture-file", callers).await.unwrap_err();
            assert_eq!(err.code, "APPROVAL_REQUIRED");
        }
        assert!(!downloads.path().join("fixture-file").exists());

        // Bad paths still fail with INVALID_ARGUMENT for authorized callers.
        let person = vec![serde_json::json!({"kind": "human", "id": "alice"})];
        for path in ["../fixture-file", "missing"] {
            assert_eq!(
                call(path, person.clone()).await.unwrap_err().code,
                "INVALID_ARGUMENT"
            );
        }

        // Person click saves straight into Downloads and raises an ordinary notice, no card.
        let first = call("fixture-file", person).await.unwrap();
        assert_eq!(first["state"], "saved");
        assert_eq!(first["name"], "fixture-file");
        assert_eq!(
            std::fs::read(downloads.path().join("fixture-file")).unwrap(),
            b"# Plan"
        );

        // Agent request never overwrites the existing file; it appends a number behind the name.
        let agent = vec![serde_json::json!({"kind": "agent", "id": "assistant-1"})];
        let second = call("fixture-file", agent).await.unwrap();
        assert_eq!(second["state"], "saved");
        assert_eq!(second["name"], "fixture-file (2)");
        assert_eq!(
            std::fs::read(downloads.path().join("fixture-file (2)")).unwrap(),
            b"# Plan"
        );

        let pending = fixture.store.pending_app_file_exports(16).unwrap();
        assert!(pending.is_empty(), "export must not create pending cards");
        let inbox = fixture
            .store
            .person_inbox_state("alice", crate::session::unix_epoch_ms())
            .unwrap();
        let saved_notices: Vec<_> = inbox
            .notices
            .iter()
            .filter(|notice| notice.title == "Saved to Downloads")
            .collect();
        assert_eq!(saved_notices.len(), 2);
        assert!(saved_notices
            .iter()
            .any(|notice| notice.body.as_deref() == Some("fixture-file")));
        assert!(saved_notices
            .iter()
            .any(|notice| notice.body.as_deref() == Some("fixture-file (2)")));
    });
}

#[test]
fn an_import_with_a_lost_publication_reply_never_releases_its_one_use_grant() {
    use crate::durable_state::app_files::TestPublicationFault;
    use std::sync::atomic::Ordering;

    let fixture = Fixture::new(Mode::Ready);
    let fault = Arc::new(TestPublicationFault {
        drop_reply: true,
        ..Default::default()
    });
    fixture.runtime.block_on(async {
        let service = AppFileGrantBroker::fixture(
            fixture.store.clone(),
            "alice".into(),
            fixture.catalog.clone(),
            fixture.admission.clone(),
            fixture.data(),
            true,
        )
        .fixture_with_publication_fault(fault.clone());
        let mut peer = TestPeer::start_with(Arc::new(GrantDelegate(service)));
        peer.send("pick", "host.pick_file", serde_json::json!({}))
            .await;
        let operation = peer.response().await.1.unwrap()["operationId"]
            .as_str()
            .unwrap()
            .to_owned();
        let store = fixture.store.clone();
        let granted = tokio::task::spawn_blocking(move || {
            store
                .app_file_grant(FileGrantCommand::Grant {
                    owner: "alice".into(),
                    operation_id: operation,
                    files: vec![GrantedFile {
                        name: "notes.md".into(),
                        contents: b"published once".to_vec(),
                    }],
                    now_ms: crate::session::unix_epoch_ms(),
                })
                .unwrap()
                .unwrap()
        })
        .await
        .unwrap();
        let import = serde_json::json!({"grantId":granted.grants[0],"destination":"fixture-file"});
        peer.send("lost", "files.import", import.clone()).await;
        let lost = peer.response().await.1.unwrap_err();
        peer.send("replay", "files.import", import).await;
        let replay = peer.response().await.1.unwrap_err();
        peer.close().await;
        assert_eq!(
            fault.publications.load(Ordering::SeqCst),
            1,
            "a lost publication ACK must not make a consumed import grant reusable"
        );
        assert_eq!(lost.code, "APP_FILE_OUTCOME_UNCERTAIN");
        assert_eq!(lost.retryable, Some(false));
        assert_eq!(replay.code, "NOT_FOUND");
    });
    assert_eq!(
        fixture.observed.private_file().unwrap(),
        Some(b"published once".to_vec())
    );
    assert_eq!(fixture.observed.pending_file_replacements().unwrap(), 0);
    assert_eq!(fixture.admission.available_permits(), 8);
}

#[test]
fn a_request_whose_waiting_call_went_away_ends_unless_the_owner_already_answered() {
    let fixture = Fixture::new(Mode::Ready);
    fixture.runtime.block_on(async {
        let mut peer = TestPeer::start_with(broker(&fixture, true));
        let mut open = Vec::new();
        for id in ["abandoned", "answered"] {
            peer.send(id, "host.pick_file", serde_json::json!({})).await;
            open.push(
                peer.response().await.1.unwrap()["operationId"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
        }
        let store = fixture.store.clone();
        let answered = open[1].clone();
        tokio::task::spawn_blocking(move || {
            store.app_file_grant(FileGrantCommand::Grant {
                owner: "alice".into(),
                operation_id: answered,
                files: vec![GrantedFile {
                    name: "notes.md".into(),
                    contents: b"# Notes".to_vec(),
                }],
                now_ms: crate::session::unix_epoch_ms(),
            })
        })
        .await
        .unwrap()
        .unwrap();
        for operation in &open {
            peer.send(
                "cancel",
                "host.pick_file_cancel",
                serde_json::json!({"operationId": operation}),
            )
            .await;
            peer.response().await.1.unwrap();
        }
        for (operation, state) in open.iter().zip(["expired", "granted"]) {
            peer.send(
                "status",
                "host.pick_file_status",
                serde_json::json!({"operationId": operation}),
            )
            .await;
            assert_eq!(peer.response().await.1.unwrap()["state"], state);
        }
        peer.close().await;
    });
}

#[test]
fn a_cancel_racing_the_owners_answer_never_discards_the_chosen_file() {
    const ROUNDS: u64 = 300;
    let fixture = Fixture::new(Mode::Ready);
    fixture.runtime.block_on(async {
        let mut peer = TestPeer::start_with(broker(&fixture, true));
        for round in 0..ROUNDS {
            peer.send("pick", "host.pick_file", serde_json::json!({}))
                .await;
            let operation = peer.response().await.1.unwrap()["operationId"]
                .as_str()
                .unwrap()
                .to_owned();
            let store = fixture.store.clone();
            let answered = operation.clone();
            let answer = tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_micros(round % 40 * 20)).await;
                tokio::task::spawn_blocking(move || {
                    store.app_file_grant(FileGrantCommand::Grant {
                        owner: "alice".into(),
                        operation_id: answered,
                        files: vec![GrantedFile {
                            name: "notes.md".into(),
                            contents: b"# Notes".to_vec(),
                        }],
                        now_ms: crate::session::unix_epoch_ms(),
                    })
                })
                .await
                .unwrap()
            });
            peer.send(
                "cancel",
                "host.pick_file_cancel",
                serde_json::json!({"operationId": operation}),
            )
            .await;
            peer.response().await.1.unwrap();
            let answered_in_time = answer.await.unwrap().is_ok();
            peer.send(
                "status",
                "host.pick_file_status",
                serde_json::json!({"operationId": operation}),
            )
            .await;
            let state = peer.response().await.1.unwrap()["state"].clone();
            assert_eq!(
                state,
                if answered_in_time {
                    "granted"
                } else {
                    "expired"
                },
                "round {round}: the owner's answer was {} but the request is {state}",
                if answered_in_time {
                    "accepted"
                } else {
                    "refused"
                },
            );
        }
        peer.close().await;
    });
}
