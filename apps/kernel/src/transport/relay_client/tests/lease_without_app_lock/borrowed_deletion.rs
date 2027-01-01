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

#[derive(Clone, Copy, Debug)]
enum Delete {
    Borrowed,
    Parent,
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
