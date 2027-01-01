use super::*;

#[test]
fn row2793_open_the_room_while_deleting_a_borrowed_agent() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("delete-borrowed", || check(Delete::Borrowed));
}

#[test]
fn row2793_open_the_room_while_deleting_a_local_parent() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("delete-parent", || check(Delete::Parent));
}

#[test]
fn row2793_open_the_room_while_deleting_finished_agents() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("delete-finished", || check(Delete::Finished));
}

#[test]
fn row2793_a_refused_child_cleanup_leaves_the_whole_tree_open() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("refused-parent", || check(Delete::RefusedParent));
}

#[derive(Clone, Copy, Debug)]
enum Delete {
    Borrowed,
    Parent,
    RefusedParent,
    Finished,
}

async fn check(kind: Delete) {
    let _relay_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let connected = connected().await;
    let Connected {
        home, room, lead, ..
    } = &connected;
    let request = |body: serde_json::Value| serde_json::from_value(body).unwrap();
    let far = home.send("far", connected.borrow("far")).await.unwrap();
    let LocalDaemonResponse::AgentSpawned { agent: far, .. } = far else {
        panic!("missing borrowed agent");
    };
    let target = if matches!(kind, Delete::Borrowed) {
        far.id().to_owned()
    } else {
        let local = request(serde_json::json!({"SpawnAgent": {
            "session_id": room.id(), "alias": "near", "provider": "managed-dev-stub",
            "model": null, "effort": null, "worktree_id": connected.folder.path(),
        }}));
        let near = home.send("near", local).await.unwrap();
        let LocalDaemonResponse::AgentSpawned { agent: near, .. } = near else {
            panic!("missing local parent");
        };
        let below = request(serde_json::json!({"SetAgentParent": {
            "session_id": room.id(), "agent_id": far.id(), "parent_agent_id": near.id(),
        }}));
        home.send("place", below).await.unwrap();
        near.id().to_owned()
    };
    let before = home.agents_on_the_worker().await;
    assert!(before > 0);
    let busy = home.worker.lock().await;
    let command = match kind {
        Delete::Finished => "DeleteFinishedAgents",
        _ => "DestroyAgent",
    };
    let delete = request(serde_json::json!({command: {
        "session_id": room.id(), "agent_id": target,
    }}));
    if matches!(kind, Delete::RefusedParent) {
        home.app.lock().await.config.relay_request_timeout_ms = 1_000;
        let result = tokio::time::timeout(Duration::from_secs(20), home.send("delete", delete))
            .await
            .expect("the worker wait ends");
        drop(busy);
        assert!(
            matches!(result, Err(DaemonError::AgentWorkerCleanup { .. })),
            "{result:?}"
        );
        let state = home.router.runtime_state();
        state.end_orphaned_sub_agents().await;
        for id in [target.as_str(), far.id()] {
            assert!(state.list_agents().iter().any(|a| a.id() == id));
            assert!(!state
                .prompt_state_owner_for_test()
                .is_fenced_for_deletion(id));
        }
        connected.stop().await;
        return;
    }
    let waited = {
        let deleting = home.send("delete", delete);
        tokio::pin!(deleting);
        assert!(futures_util::poll!(&mut deleting).is_pending());
        let meanwhile = async {
            let attach = request(serde_json::json!({"AttachToSession": {
                "session_id": room.id(), "client_id": "person", "capability_level": "FullTerminal",
            }}));
            home.send("open", attach).await.unwrap();
            let focus = request(serde_json::json!({"FocusAgent": {
                "session_id": room.id(), "agent_id": lead.id(),
            }}));
            home.send("choose", focus).await.unwrap();
            let state = home.router.runtime_state();
            assert!(
                state
                    .prompt_state_owner_for_test()
                    .is_fenced_for_deletion(far.id()),
                "the borrowed agent must refuse new work while deletion waits"
            );
            assert!(state
                .prompt_state_owner_for_test()
                .is_fenced_for_deletion(&target));
            if matches!(kind, Delete::Parent) {
                let fork = request(serde_json::json!({"ForkAgent": {
                    "session_id": room.id(), "source_agent_ref": "near",
                }}));
                let refused = home.send("fork", fork).await.unwrap_err();
                assert!(refused.to_string().contains("being deleted"), "{refused}");
            }
            let reparent = request(serde_json::json!({"SetAgentParent": {
                "session_id": room.id(), "agent_id": far.id(), "parent_agent_id": lead.id(),
            }}));
            assert!(home.send("reparent", reparent).await.is_err());
        };
        let start = std::time::Instant::now();
        tokio::pin!(meanwhile);
        let waited = tokio::select! {
            result = &mut deleting => panic!("worker was still held: {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(5), &mut meanwhile) => result.is_err(),
        };
        drop(busy);
        if waited {
            tokio::time::timeout(Duration::from_secs(30), &mut meanwhile)
                .await
                .unwrap();
        }
        eprintln!(
            "{kind:?} open and select took {:?}, waited for worker: {waited}",
            start.elapsed()
        );
        tokio::time::timeout(Duration::from_secs(30), &mut deleting)
            .await
            .unwrap()
            .unwrap();
        waited
    };
    assert_eq!(home.agents_on_the_worker().await, before - 1);
    let state = home.router.runtime_state();
    let left = state.list_agents();
    assert!(!left.iter().any(|a| a.id() == far.id() || a.id() == target));
    assert_eq!(
        state
            .owned
            .session_store
            .get_session(room.id())
            .unwrap()
            .focused_agent_id(),
        Some(lead.id())
    );
    connected.stop().await;
    assert!(!waited, "opening the Room waited for {kind:?}");
}
async fn after_a_failed_cleanup(connected: &Connected) -> crate::agent::AgentInstance {
    let home = &connected.home;
    let borrowed = home.send("stuck-borrow", connected.borrow("far")).await;
    let Ok(LocalDaemonResponse::AgentSpawned { agent, .. }) = borrowed else {
        panic!("the agent starts on the worker: {borrowed:?}");
    };
    let waits = {
        let mut app = home.app.lock().await;
        std::mem::replace(&mut app.config.relay_request_timeout_ms, 1_000)
    };
    let busy = home.worker.lock().await;
    let failed = tokio::time::timeout(
        Duration::from_secs(20),
        home.send("stuck-delete", connected.delete_finished(&agent)),
    )
    .await
    .expect("the deletion gives the silent machine up");
    drop(busy);
    home.app.lock().await.config.relay_request_timeout_ms = waits;
    assert!(
        matches!(failed, Err(DaemonError::AgentWorkerCleanup { .. })),
        "the machine did not end the agent: {failed:?}"
    );
    let left = home.router.runtime_state().list_agents();
    assert!(
        left.iter().any(|left| left.id() == agent.id()),
        "the agent stays"
    );
    agent
}

impl Connected {
    fn delete_finished(&self, agent: &crate::agent::AgentInstance) -> LocalDaemonRequest {
        serde_json::from_value(serde_json::json!({"DeleteFinishedAgents": {
            "session_id": self.room.id(), "agent_id": agent.id(),
        }}))
        .unwrap()
    }
}

#[test]
fn row2793_a_refused_cleanup_reopens_the_agent_to_messages() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stuck-deletion-message", || async {
        let _relay_guard = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let connected = connected().await;
        let agent = after_a_failed_cleanup(&connected).await;
        let state = connected.home.router.runtime_state();
        let room = state
            .owned
            .session_store
            .get_session(connected.room.id())
            .unwrap();
        let message = crate::session::PromptQueueItem::new(
            "after-the-failed-cleanup",
            "person",
            agent.id(),
            "are you still there?",
            crate::session::PromptStatus::Queued,
        );
        let taken = state
            .prompt_state_owner_for_test()
            .submit_prepared_prompt(&room, message, false);
        assert!(taken.is_ok(), "the agent takes a message: {taken:?}");
        connected.stop().await;
    });
}
