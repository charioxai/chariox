// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::time::{Duration, Instant};

fn open(
    config: crate::config::DaemonConfig,
) -> (
    std::sync::Arc<tokio::sync::Mutex<crate::DaemonApp>>,
    KernelRuntimeState,
) {
    let app = std::sync::Arc::new(tokio::sync::Mutex::new(
        crate::DaemonApp::bootstrap(config).unwrap(),
    ));
    let runtime =
        crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(app.clone(), 16)
            .runtime_state();
    (app, runtime)
}

async fn room(
    runtime: &KernelRuntimeState,
    tree: &crate::test_support::TestWorktree,
) -> crate::session::RuntimeSession {
    let LocalDaemonResponse::SessionCreated { session, .. } = runtime
        .create_session_response(tree.session_request())
        .await
        .unwrap()
    else {
        panic!("expected Room")
    };
    runtime.session_snapshot(session.id()).await.unwrap()
}

#[derive(Clone, Copy, Debug)]
enum Change {
    Star,
    Alias,
    Output,
    Assistant,
    Reminder,
    Task,
    Activate,
    Import,
    Reopen,
}

async fn race(change: Change) {
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree = crate::test_support::TestWorktree::new("room-writes");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let owner = session.owner_user_id();
    let agent = session.agents()[0].id();
    let assistant = crate::session::SessionAssistant::new("Rose".into());
    let mut initial = runtime.owned.session_store.get_session(id).unwrap();
    initial.note_agent_output_sequence(agent, 1);
    if matches!(change, Change::Assistant) {
        initial.set_assistant(Some(assistant.clone()));
    }
    runtime.owned.session_store.restore_session(initial);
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
    if matches!(change, Change::Reopen) {
        runtime.end_session(id).await.unwrap();
    }

    // Once the first writer has prepared its record, give a second writer a turn.
    // A serialized writer may have to finish before the second can proceed.
    let other = runtime.clone();
    let key = id.to_owned();
    let (send, recv) = std::sync::mpsc::channel();
    crate::agent::agent_write_hook::before_next_write(id, move || {
        let (done, wait) = std::sync::mpsc::channel();
        send.send(std::thread::spawn(move || {
            other.revoke_session_invite(&key, "withdraw").unwrap();
            other
                .join_session_invite(&key, "use", "juniper".into(), 1)
                .unwrap();
            let _ = done.send(());
        }))
        .unwrap();
        let _ = wait.recv_timeout(Duration::from_millis(500));
    });
    match change {
        Change::Star => {
            runtime.set_room_pinned(id, true, owner).await.unwrap();
        }
        Change::Alias => {
            runtime.alias_session(id, "Garden".into()).await.unwrap();
        }
        Change::Output => {
            runtime
                .acknowledge_agent_output_seen(id, agent, owner)
                .await
                .unwrap();
        }
        Change::Assistant => {
            runtime
                .rename_assistant(&assistant.assistant_id, "Fern")
                .await
                .unwrap();
        }
        Change::Reminder => {
            runtime
                .create_agent_schedule_trigger(
                    id,
                    agent,
                    owner,
                    crate::session::AgentSchedule::interval(
                        60,
                        crate::session::AgentTriggerRepeat::Every,
                    ),
                    crate::session::AgentTriggerBusyPolicy::Queue,
                    None,
                )
                .unwrap();
        }
        Change::Activate => {
            runtime
                .activate_meta_mode_for_prompt(id, agent, "count flowers")
                .await
                .unwrap();
        }
        Change::Task => {
            runtime
                .enqueue_metaagent_task(id, agent, "desk", "count flowers", vec![])
                .unwrap();
        }
        Change::Import => {
            let import =
                crate::provider::ExternalProviderImportMetadata::observed_history_for_profile(
                    "codex", "default", "garden",
                );
            let mut app = app.lock().await;
            use chariox_kernel_state::runtime::external_provider_session_control::targets;
            targets::persist_external_import_metadata(&mut app, id, agent, import).unwrap();
        }
        Change::Reopen => {
            runtime.restore_session(id, owner).await.unwrap();
        }
    }
    recv.try_recv()
        .expect("expected the Room write")
        .join()
        .unwrap();
    assert!(runtime
        .session_snapshot(id)
        .await
        .unwrap()
        .has_member("juniper"));
    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    let after = restarted.session_snapshot(id).await.unwrap();
    assert!(
        restarted
            .join_session_invite(id, "withdraw", "late".into(), 2)
            .is_err(),
        "{change:?} restored a revoked invitation"
    );
    assert!(after.has_member("juniper"), "{change:?} lost a member");
    assert_ne!(after.status(), crate::session::SessionStatus::Ended);
}

#[tokio::test]
async fn star() {
    race(Change::Star).await;
}
#[tokio::test]
async fn alias() {
    race(Change::Alias).await;
}
#[tokio::test]
async fn output_seen() {
    race(Change::Output).await;
}
#[tokio::test]
async fn assistant() {
    race(Change::Assistant).await;
}
#[tokio::test]
async fn reminder() {
    race(Change::Reminder).await;
}
#[tokio::test]
async fn activation() {
    race(Change::Activate).await;
}
#[tokio::test]
async fn task() {
    race(Change::Task).await;
}
#[tokio::test]
async fn import() {
    race(Change::Import).await;
}
#[tokio::test]
async fn reopen() {
    race(Change::Reopen).await;
}

#[tokio::test]
async fn metadata_changes_do_not_move_a_room_in_recent_use() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("room-metadata");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let mut before = runtime.owned.session_store.get_session(id).unwrap();
    let assistant = crate::session::SessionAssistant::new("Rose".into());
    before.set_assistant(Some(assistant.clone()));
    let last_used = before.last_used_at_ms();
    runtime.owned.session_store.restore_session(before);
    let pinned = runtime
        .set_room_pinned(id, true, session.owner_user_id())
        .await
        .unwrap();
    runtime
        .rename_assistant(&assistant.assistant_id, "Fern")
        .await
        .unwrap();
    assert_eq!(pinned.last_used_at_ms(), last_used);
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(id)
            .unwrap()
            .last_used_at_ms(),
        last_used
    );
}

#[tokio::test]
async fn failed_star_is_invisible() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("room-refusal");
    let session = room(&runtime, &tree).await;
    let store = runtime.owned.session_store.clone();
    let key = session.id().to_owned();
    crate::agent::agent_write_hook::before_next_write(session.id(), move || {
        assert!(!store.get_session(&key).unwrap().pinned());
    });
    let connection = install_durable_event_failure(&runtime, "fail_star", "session.updated");
    assert!(runtime
        .set_room_pinned(session.id(), true, session.owner_user_id())
        .await
        .is_err());
    connection.execute_batch("DROP TRIGGER fail_star;").unwrap();
    assert!(!runtime
        .session_snapshot(session.id())
        .await
        .unwrap()
        .pinned());
}

#[tokio::test]
async fn one_delayed_write_leaves_the_other_room_free() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let a = crate::test_support::TestWorktree::new("room-slow");
    let b = crate::test_support::TestWorktree::new("room-quick");
    let first = room(&runtime, &a).await;
    let second = room(&runtime, &b).await;
    let (send, recv) = std::sync::mpsc::channel();
    crate::agent::agent_write_hook::before_next_write(first.id(), move || {
        send.send(()).unwrap();
        std::thread::sleep(Duration::from_secs(2));
    });
    let other = runtime.clone();
    let slow = std::thread::spawn(move || {
        other
            .create_session_invite(
                first.id(),
                "one".into(),
                first.owner_user_id().into(),
                None,
                None,
                crate::session::CollaborationLevel::Private,
            )
            .unwrap()
    });
    recv.recv_timeout(Duration::from_secs(5)).unwrap();
    let now = Instant::now();
    runtime
        .set_room_pinned(second.id(), true, second.owner_user_id())
        .await
        .unwrap();
    let elapsed = now.elapsed();
    let overlapped = !slow.is_finished();
    slow.join().unwrap();
    eprintln!("other Room saved in {elapsed:?}");
    assert!(overlapped, "another Room waited for the delayed save");
}

#[tokio::test]
async fn busy_room_latency() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("room-busy");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    for _ in 1..20 {
        runtime
            .owned
            .agent_store
            .create_default_agent(
                id,
                session.worktree_id(),
                "codex",
                &mut runtime.owned.session_store.write(),
            )
            .unwrap();
    }
    let agents = runtime.owned.agent_store.get_session_agents(id);
    assert_eq!(agents.len(), 20);
    let mut samples = Vec::new();
    for round in 1..=12 {
        for agent in &agents {
            let mut sessions = runtime.owned.session_store.write();
            let mut current = sessions.get_session(id).unwrap();
            current.note_agent_output_sequence(agent.id(), round);
            sessions.restore_session(current);
            drop(sessions);
            let start = Instant::now();
            runtime
                .acknowledge_agent_output_seen(id, agent.id(), session.owner_user_id())
                .await
                .unwrap();
            if round > 2 {
                samples.push(start.elapsed().as_micros());
            }
        }
    }
    samples.sort_unstable();
    eprintln!(
        "20 agents, 200 output acknowledgements in us, p50 {} p95 {} p99 {}",
        samples[99], samples[189], samples[197]
    );
}

async fn workflow_keeps_members(responsibility: bool) {
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree = crate::test_support::TestWorktree::new("workflow-room");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let owner = session.owner_user_id();
    runtime
        .create_session_invite(
            id,
            "withdraw".into(),
            owner.into(),
            None,
            None,
            crate::session::CollaborationLevel::Private,
        )
        .unwrap();
    let flow = runtime
        .owned
        .session_store
        .write()
        .create_workflow(id, Some("flowers".into()))
        .unwrap();
    if responsibility {
        runtime
            .owned
            .session_store
            .write()
            .set_workflow_responsible(
                id,
                flow.id(),
                crate::session::WorkflowResponsible::Agent {
                    kernel_id: runtime.owned.home_kernel_id(),
                    room_id: id.into(),
                    agent_id: session.agents()[0].id().into(),
                    label: "Fern".into(),
                },
                None,
            )
            .unwrap();
    }
    let stale = runtime.session_snapshot(id).await.unwrap();
    runtime.revoke_session_invite(id, "withdraw").unwrap();
    runtime
        .append_session_durable_event("session.updated", &stale, "workflow")
        .await
        .unwrap();
    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    assert!(restarted
        .join_session_invite(id, "withdraw", "late".into(), 2)
        .is_err());
    let after = restarted.session_snapshot(id).await.unwrap();
    assert_eq!(
        after
            .workflow(flow.id())
            .unwrap()
            .responsible()
            .agent()
            .is_some(),
        responsibility
    );
}

#[tokio::test]
async fn workflow_edit_is_separate() {
    workflow_keeps_members(false).await;
}
#[tokio::test]
async fn workflow_responsibility_is_separate() {
    workflow_keeps_members(true).await;
}

#[tokio::test]
async fn output_arriving_during_a_save_stays_unread() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("unread");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let agent = session.agents()[0].id().to_owned();
    let store = runtime.owned.session_store.clone();
    store
        .write()
        .get_session_mut_for_operation(id, "output")
        .unwrap()
        .note_agent_output_sequence(&agent, 1);
    let key = id.to_owned();
    let writer = agent.clone();
    crate::agent::agent_write_hook::before_next_write(id, move || {
        store
            .write()
            .get_session_mut_for_operation(&key, "output")
            .unwrap()
            .note_agent_output_sequence(&writer, 2);
    });
    let seen = || runtime.acknowledge_agent_output_seen(id, &agent, session.owner_user_id());
    assert!(seen().await.unwrap().changed);
    assert!(seen().await.unwrap().changed);
    assert!(!seen().await.unwrap().changed);
}

#[tokio::test]
async fn refused_agent_write_keeps_the_room_archived() {
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree = crate::test_support::TestWorktree::new("refused-reopen");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    runtime.end_session(id).await.unwrap();
    let connection = install_durable_event_failure(&runtime, "fail_agent", "agent.updated");
    assert!(runtime
        .restore_session(id, session.owner_user_id())
        .await
        .is_err());
    connection
        .execute_batch("DROP TRIGGER fail_agent;")
        .unwrap();
    drop(connection);
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(id)
            .unwrap()
            .status(),
        crate::session::SessionStatus::Ended
    );
    assert!(runtime.owned.agent_store.get_session_agents(id).is_empty());
    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    assert_eq!(
        restarted
            .owned
            .session_store
            .get_session(id)
            .unwrap()
            .status(),
        crate::session::SessionStatus::Ended
    );
}

#[tokio::test]
async fn refused_agent_write_keeps_the_import_out_of_the_room() {
    use chariox_kernel_state::runtime::external_provider_session_control::targets;
    let config = crate::config::DaemonConfig::for_tests();
    let (app, runtime) = open(config.clone());
    let tree = crate::test_support::TestWorktree::new("refused-import");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let agent = session.agents()[0].id();
    let connection = install_durable_event_failure(&runtime, "fail_agent", "agent.updated");
    let import = crate::provider::ExternalProviderImportMetadata::observed_history_for_profile(
        "codex", "default", "garden",
    );
    assert!(
        targets::persist_external_import_metadata(&mut *app.lock().await, id, agent, import)
            .is_err()
    );
    connection
        .execute_batch("DROP TRIGGER fail_agent;")
        .unwrap();
    drop(connection);
    assert!(runtime
        .owned
        .session_store
        .get_session(id)
        .unwrap()
        .external_provider_imports()
        .is_empty());
    assert!(runtime
        .owned
        .agent_store
        .get_agent(agent)
        .unwrap()
        .external_provider_import()
        .is_none());
    drop(runtime);
    drop(app);
    let (_app, restarted) = open(config);
    assert!(restarted
        .owned
        .session_store
        .get_session(id)
        .unwrap()
        .external_provider_imports()
        .is_empty());
}

#[path = "room_writes/checkpoint.rs"]
mod checkpoint;
#[path = "room_writes/lifecycle.rs"]
mod lifecycle;
#[path = "room_writes/recovery.rs"]
mod recovery;
