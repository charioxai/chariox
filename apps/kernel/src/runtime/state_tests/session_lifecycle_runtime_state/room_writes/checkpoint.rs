// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn immediate_scheduler(
    runtime: &KernelRuntimeState,
) -> crate::durable_snapshot::DurableSnapshotScheduler {
    let owner_id = runtime.owned.config_projection.snapshot().daemon_id;
    crate::durable_snapshot::DurableSnapshotScheduler::new(
        owner_id,
        crate::durable_snapshot::DurableSnapshotSources {
            durable_state: runtime.owned.durable_state_store.clone(),
            sessions: runtime.owned.session_store.clone(),
            agents: runtime.owned.agent_store.clone(),
            slices: runtime.owned.slice_store.clone(),
            metaagent_events: runtime.owned.metaagent_events.clone(),
            prompts: runtime.owned.prompt_state_owner.clone(),
        },
        1,
    )
}

#[tokio::test]
async fn checkpoint_after_room_commit_preserves_revoked_invite_and_lets_other_rooms_proceed() {
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree_a = crate::test_support::TestWorktree::new("ckpt-room-a");
    let tree_b = crate::test_support::TestWorktree::new("ckpt-room-b");
    let room_a = room(&runtime, &tree_a).await;
    let room_b = room(&runtime, &tree_b).await;
    let id_a = room_a.id().to_owned();
    let id_b = room_b.id().to_owned();
    let owner = room_a.owner_user_id().to_owned();

    runtime
        .create_session_invite(
            &id_a,
            "withdraw".into(),
            owner.clone(),
            None,
            None,
            crate::session::CollaborationLevel::Private,
        )
        .unwrap();

    let (committed_tx, committed_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    crate::session::room_write_hook::after_next_commit(&id_a, move || {
        committed_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    });

    let writer_runtime = runtime.clone();
    let writer_id_a = id_a.clone();
    let writer = std::thread::spawn(move || {
        writer_runtime
            .revoke_session_invite(&writer_id_a, "withdraw")
            .unwrap();
    });
    committed_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("Room A commit did not reach hook");

    let scheduler = immediate_scheduler(&runtime);
    let (ckpt_done_tx, ckpt_done_rx) = std::sync::mpsc::channel();
    let checkpointer = std::thread::spawn(move || {
        let outcome = scheduler.tick_once().unwrap();
        let _ = ckpt_done_tx.send(outcome);
    });

    // Another Room must proceed without waiting on Room A or on checkpoint capture.
    runtime.set_room_pinned(&id_b, true, &owner).await.unwrap();
    runtime
        .alias_session(&id_b, "otherroom".into())
        .await
        .unwrap();

    // Give an uncoordinated checkpoint time to observe the committed sequence
    // while Room A is still paused before `finish_room`.
    let finished_early = ckpt_done_rx.recv_timeout(Duration::from_millis(250)).ok();
    assert!(
        finished_early.is_none(),
        "checkpoint finished before Room A published its committed change"
    );

    release_tx.send(()).unwrap();
    writer.join().unwrap();
    let outcome = match finished_early {
        Some(outcome) => outcome,
        None => ckpt_done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("checkpoint did not finish after Room A published"),
    };
    checkpointer.join().unwrap();
    assert!(outcome.wrote_snapshot);

    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    assert!(
        restarted
            .join_session_invite(&id_a, "withdraw", "late".into(), 1)
            .is_err(),
        "checkpoint between Room commit and publication restored a revoked invitation"
    );
    let after_b = restarted.session_snapshot(&id_b).await.unwrap();
    assert!(after_b.pinned(), "other Room lost its pin");
    assert_eq!(after_b.alias(), Some("otherroom"));
}

#[tokio::test]
async fn checkpoint_before_reopen_companion_agents_preserves_restored_agents_and_lets_other_rooms_proceed(
) {
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree_a = crate::test_support::TestWorktree::new("ckpt-reopen-a");
    let tree_b = crate::test_support::TestWorktree::new("ckpt-reopen-b");
    let room_a = room(&runtime, &tree_a).await;
    let room_b = room(&runtime, &tree_b).await;
    let id_a = room_a.id().to_owned();
    let id_b = room_b.id().to_owned();
    let owner = room_a.owner_user_id().to_owned();
    let agent_a = room_a.agents()[0].id().to_owned();

    runtime.end_session(&id_a).await.unwrap();
    assert!(runtime
        .owned
        .agent_store
        .get_session_agents(&id_a)
        .is_empty());

    let (paused_tx, paused_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    crate::session::room_write_hook::before_next_companion_publish(&id_a, move || {
        paused_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    });

    let writer_runtime = runtime.clone();
    let writer_id_a = id_a.clone();
    let writer_owner = owner.clone();
    let writer = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                writer_runtime
                    .restore_session(&writer_id_a, &writer_owner)
                    .await
                    .unwrap();
            });
    });
    paused_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("reopen did not reach companion-agent hook");

    let scheduler = immediate_scheduler(&runtime);
    let (ckpt_done_tx, ckpt_done_rx) = std::sync::mpsc::channel();
    let checkpointer = std::thread::spawn(move || {
        let outcome = scheduler.tick_once().unwrap();
        let _ = ckpt_done_tx.send(outcome);
    });

    runtime
        .alias_session(&id_b, "otherduringreopen".into())
        .await
        .unwrap();

    let finished_early = ckpt_done_rx.recv_timeout(Duration::from_millis(250)).ok();
    assert!(
        finished_early.is_none(),
        "checkpoint finished before Room A published its committed change"
    );

    release_tx.send(()).unwrap();
    writer.join().unwrap();
    let outcome = match finished_early {
        Some(outcome) => outcome,
        None => ckpt_done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("checkpoint did not finish after reopen published agents"),
    };
    checkpointer.join().unwrap();
    assert!(outcome.wrote_snapshot);

    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    let after_a = restarted.session_snapshot(&id_a).await.unwrap();
    assert_ne!(after_a.status(), crate::session::SessionStatus::Ended);
    assert!(
        restarted.owned.agent_store.get_agent(&agent_a).is_ok(),
        "checkpoint before reopen companion-agent publication lost the Room's restored agent"
    );
    assert_eq!(
        restarted.session_snapshot(&id_b).await.unwrap().alias(),
        Some("otherduringreopen")
    );
}

#[tokio::test]
async fn checkpoint_before_import_companion_agent_preserves_import_metadata_and_lets_other_rooms_proceed(
) {
    use chariox_kernel_state::runtime::external_provider_session_control::targets;

    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree_a = crate::test_support::TestWorktree::new("ckpt-import-a");
    let tree_b = crate::test_support::TestWorktree::new("ckpt-import-b");
    let room_a = room(&runtime, &tree_a).await;
    let room_b = room(&runtime, &tree_b).await;
    let id_a = room_a.id().to_owned();
    let id_b = room_b.id().to_owned();
    let agent_a = room_a.agents()[0].id().to_owned();

    let (paused_tx, paused_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    crate::session::room_write_hook::before_next_companion_publish(&id_a, move || {
        paused_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    });

    let writer_app = app.clone();
    let writer_id_a = id_a.clone();
    let writer_agent_a = agent_a.clone();
    let writer = std::thread::spawn(move || {
        let import = crate::provider::ExternalProviderImportMetadata::observed_history_for_profile(
            "codex", "default", "garden",
        );
        let mut locked = writer_app.blocking_lock();
        targets::persist_external_import_metadata(
            &mut locked,
            &writer_id_a,
            &writer_agent_a,
            import,
        )
        .unwrap();
    });
    paused_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("import did not reach companion-agent hook");

    let scheduler = immediate_scheduler(&runtime);
    let (ckpt_done_tx, ckpt_done_rx) = std::sync::mpsc::channel();
    let checkpointer = std::thread::spawn(move || {
        let outcome = scheduler.tick_once().unwrap();
        let _ = ckpt_done_tx.send(outcome);
    });

    runtime
        .alias_session(&id_b, "otherduringimport".into())
        .await
        .unwrap();

    let finished_early = ckpt_done_rx.recv_timeout(Duration::from_millis(250)).ok();
    assert!(
        finished_early.is_none(),
        "checkpoint finished before Room A published its committed change"
    );

    release_tx.send(()).unwrap();
    writer.join().unwrap();
    let outcome = match finished_early {
        Some(outcome) => outcome,
        None => ckpt_done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("checkpoint did not finish after import published agent"),
    };
    checkpointer.join().unwrap();
    assert!(outcome.wrote_snapshot);

    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    let restored_agent = restarted.owned.agent_store.get_agent(&agent_a).unwrap();
    assert!(
        restored_agent.external_provider_import().is_some(),
        "checkpoint before import companion-agent publication lost agent import metadata"
    );
    assert_eq!(
        restarted.session_snapshot(&id_b).await.unwrap().alias(),
        Some("otherduringimport")
    );
}

#[tokio::test]
async fn checkpoint_during_closing_room_preserves_ended_state_on_restart() {
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree_a = crate::test_support::TestWorktree::new("ckpt-closing-a");
    let room_a = room(&runtime, &tree_a).await;
    let id_a = room_a.id().to_owned();

    let (closing_guard, ()) = runtime
        .owned
        .session_store
        .save_ended_room(&runtime.owned.durable_state_store, &id_a, |_| {
            Ok((
                runtime.owned.session_end_snapshot(&id_a)?,
                serde_json::json!({"reason": "runtime_end_session"}),
                (),
            ))
        })
        .unwrap();

    // Checkpoint while ClosingRoom is still live (simulating async teardown).
    // Must not block on async teardown and must not skip `session.ended`.
    let scheduler = immediate_scheduler(&runtime);
    scheduler.tick_once().unwrap();
    app.lock().await.save_durable_state_snapshot().unwrap();

    drop(scheduler);
    drop(closing_guard);
    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    let after = restarted.owned.session_store.get_session(&id_a).unwrap();
    assert_eq!(
        after.status(),
        crate::session::SessionStatus::Ended,
        "checkpoint during ClosingRoom teardown resurrected an ended Room"
    );
}

#[tokio::test]
async fn save_durable_state_snapshot_after_room_commit_preserves_change_on_restart() {
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree_a = crate::test_support::TestWorktree::new("snap-room-a");
    let room_a = room(&runtime, &tree_a).await;
    let id_a = room_a.id().to_owned();
    let owner = room_a.owner_user_id().to_owned();

    runtime
        .create_session_invite(
            &id_a,
            "withdraw".into(),
            owner,
            None,
            None,
            crate::session::CollaborationLevel::Private,
        )
        .unwrap();

    let (committed_tx, committed_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    crate::session::room_write_hook::after_next_commit(&id_a, move || {
        committed_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    });

    let writer_runtime = runtime.clone();
    let writer_id_a = id_a.clone();
    let writer = std::thread::spawn(move || {
        writer_runtime
            .revoke_session_invite(&writer_id_a, "withdraw")
            .unwrap();
    });
    committed_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("Room A commit did not reach hook");

    let snap_app = app.clone();
    let (snap_done_tx, snap_done_rx) = std::sync::mpsc::channel();
    let snapshotter = std::thread::spawn(move || {
        snap_app
            .blocking_lock()
            .save_durable_state_snapshot()
            .unwrap();
        let _ = snap_done_tx.send(());
    });

    let finished_early = snap_done_rx
        .recv_timeout(Duration::from_millis(250))
        .is_ok();
    assert!(
        !finished_early,
        "save_durable_state_snapshot finished before Room A published its committed change"
    );

    release_tx.send(()).unwrap();
    writer.join().unwrap();
    if !finished_early {
        snap_done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("snapshot did not finish after Room A published");
    }
    snapshotter.join().unwrap();

    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    assert!(
        restarted
            .join_session_invite(&id_a, "withdraw", "late".into(), 1)
            .is_err(),
        "save_durable_state_snapshot between Room commit and publication restored a revoked invitation"
    );
}
