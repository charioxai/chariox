// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

#[tokio::test]
async fn publishing_a_new_room_keeps_a_join_since_preparation() {
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree = crate::test_support::TestWorktree::new("prepared");
    let response = runtime
        .owned
        .create_session_response(tree.session_request())
        .unwrap();
    let LocalDaemonResponse::SessionCreated { session, .. } = &response else {
        panic!("expected Room")
    };
    let id = session.id();
    runtime
        .create_session_invite(
            id,
            "use".into(),
            session.owner_user_id().into(),
            None,
            None,
            crate::session::CollaborationLevel::Private,
        )
        .unwrap();
    runtime
        .join_session_invite(id, "use", "juniper".into(), 1)
        .unwrap();
    runtime
        .publish_created_session_response(&response, None, &Default::default(), None)
        .await
        .unwrap();
    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    assert!(restarted
        .session_snapshot(id)
        .await
        .unwrap()
        .has_member("juniper"));
}

#[tokio::test]
async fn a_refused_creation_leaves_no_room_or_agent() {
    let (app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("refused");
    let before = runtime.owned.session_projection.change_sequence();
    let connection = install_durable_event_failure(&runtime, "fail_creation", "session.created");
    assert!(runtime
        .create_session_response(tree.session_request())
        .await
        .is_err());
    connection
        .execute_batch("DROP TRIGGER fail_creation;")
        .unwrap();
    assert_eq!(before, runtime.owned.session_projection.change_sequence());
    assert!(runtime
        .owned
        .session_store
        .read()
        .list_sessions()
        .is_empty());
    assert!(runtime.owned.agent_store.list_agents().is_empty());
    drop(app);
}

#[derive(Debug, Clone, Copy)]
enum Lifecycle {
    End,
    Delete,
    Enroll,
}

async fn race_lifecycle(action: Lifecycle) {
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree = crate::test_support::TestWorktree::new("late-writer");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let owner = session.owner_user_id();
    for invite in ["withdraw", "use"] {
        runtime
            .create_session_invite(
                id,
                invite.into(),
                owner.into(),
                None,
                None,
                crate::session::CollaborationLevel::Private,
            )
            .unwrap();
    }
    runtime.revoke_session_invite(id, "withdraw").unwrap();
    runtime
        .join_session_invite(id, "use", "juniper".into(), 1)
        .unwrap();

    let other = runtime.clone();
    let key = id.to_owned();
    let previous = owner.to_owned();
    let machine = app.clone();
    let (send, recv) = std::sync::mpsc::channel();
    crate::agent::agent_write_hook::before_next_write(id, move || {
        let (done, wait) = std::sync::mpsc::channel();
        send.send(std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    match action {
                        Lifecycle::End => {
                            other.end_session(&key).await.unwrap();
                        }
                        Lifecycle::Delete => {
                            other.delete_session_id(&key).await.unwrap();
                        }
                        Lifecycle::Enroll => {
                            assert!(machine
                                .lock()
                                .await
                                .change_owners(&[previous], "birch", None)
                                .unwrap()
                                .is_none());
                        }
                    }
                });
            let _ = done.send(());
        }))
        .unwrap();
        let _ = wait.recv_timeout(Duration::from_millis(500));
    });
    let _ = runtime.set_room_pinned(id, true, owner).await;
    recv.try_recv().unwrap().join().unwrap();
    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    if matches!(action, Lifecycle::Delete) {
        assert!(
            restarted.owned.session_store.get_session(id).is_err(),
            "deleted Room returned"
        );
        return;
    }
    let after = restarted.owned.session_store.get_session(id).unwrap();
    match action {
        Lifecycle::End => {
            assert_eq!(
                after.status(),
                crate::session::SessionStatus::Ended,
                "ended Room returned"
            );
            restarted.restore_session(id, owner).await.unwrap();
        }
        Lifecycle::Enroll => assert_eq!(after.owner_user_id(), "birch"),
        Lifecycle::Delete => unreachable!(),
    }
    let after = restarted.session_snapshot(id).await.unwrap();
    assert!(after.has_member("juniper"));
    assert!(restarted
        .join_session_invite(id, "withdraw", "late".into(), 2)
        .is_err());
}

#[tokio::test]
async fn an_update_cannot_reopen_an_ended_room() {
    race_lifecycle(Lifecycle::End).await;
}
#[tokio::test]
async fn an_update_cannot_recreate_a_deleted_room() {
    race_lifecycle(Lifecycle::Delete).await;
}
#[tokio::test]
async fn an_update_cannot_undo_enrollment() {
    race_lifecycle(Lifecycle::Enroll).await;
}

#[tokio::test]
async fn deleted_room_cannot_be_restored_if_project_cleanup_fails() {
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree = crate::test_support::TestWorktree::new("delete-cleanup");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    runtime.end_session(id).await.unwrap();
    // An ended Room can still be resident when a second caller deletes it.
    runtime
        .owned
        .session_store
        .write()
        .ensure_resident_session(id)
        .unwrap();
    let connection = install_durable_event_failure(&runtime, "fail_cleanup", "project.deleted");
    runtime.delete_session_id(id).await.unwrap_err();
    connection
        .execute_batch("DROP TRIGGER fail_cleanup;")
        .unwrap();
    drop(connection);
    assert!(
        runtime.owned.session_store.get_session(id).is_err(),
        "deleted Room stayed resident"
    );
    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    assert!(restarted.owned.session_store.get_session(id).is_err());
}
