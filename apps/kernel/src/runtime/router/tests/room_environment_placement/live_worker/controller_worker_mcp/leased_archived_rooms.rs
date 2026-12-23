use super::*;

/// `chariox.room.run_command` arguments for `archived-rooms <action> '<json>'`.
fn command(action: &str, arguments: serde_json::Value) -> serde_json::Value {
    json!({ "command": format!("archived-rooms {action} '{arguments}'") })
}

#[test]
fn leased_agent_forwards_archived_rooms_home_and_supports_machine_target() {
    run_test(leased_archived_rooms_scenario);
}

async fn leased_archived_rooms_scenario() {
    // Room commands are room agent tools: both kernels run with them on, the env loader's default.
    std::env::set_var("CHARIOX_ROOM_AGENT_TOOLS", "1");
    let mut fixture = LiveWorker::start().await;
    let (worker_state, worker) = start_agent_worker(&mut fixture).await;
    std::env::remove_var("CHARIOX_ROOM_AGENT_TOOLS");
    wait_for_agent_worker(&fixture).await;
    let leased = launch_leased_room_provider(
        &fixture,
        &worker,
        "keep the leased provider live for archived rooms forwarding",
    )
    .await;

    // Archive one Room on HOME and a different Room on WORKER.
    let home_room_id = dispatch_json(
        &fixture.home,
        json!({"CreateSession": {
            "workspace_id": fixture.home_state.worktree.path().to_string_lossy(),
            "worktree_id": fixture.home_state.worktree.path().to_string_lossy(),
            "alias": "home-archived-room"
        }}),
    )
    .await
    .unwrap()["SessionCreated"]["session"]["id"]
        .as_str()
        .expect("home room id")
        .to_string();
    dispatch_json(
        &fixture.home,
        json!({"EndSession": {"session_id": &home_room_id}}),
    )
    .await
    .unwrap();

    let worker_room_id = dispatch_json(
        &worker,
        json!({"CreateSession": {
            "workspace_id": worker_state.worktree.path().to_string_lossy(),
            "worktree_id": worker_state.worktree.path().to_string_lossy(),
            "alias": "worker-archived-room"
        }}),
    )
    .await
    .unwrap()["SessionCreated"]["session"]["id"]
        .as_str()
        .expect("worker room id")
        .to_string();
    dispatch_json(
        &worker,
        json!({"EndSession": {"session_id": &worker_room_id}}),
    )
    .await
    .unwrap();

    let auth_token = worker
        .runtime_state
        .runtime_mcp_auth_token_for_provider_run(&leased.worker_provider_run_id)
        .expect("leased worker run auth token");

    // Leg A: the worker forwards a leased run's `archived-rooms` command over the live relay to
    // Home instead of executing against worker state; Home's owner-worker gate refuses it on the
    // self-hosted test relay.
    let forwarded = match worker
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.room.run_command",
            command("restore", json!({"session_id": &worker_room_id})),
        )
        .await
    {
        Ok(result) => {
            assert!(!result.ok, "expected a refusal, got {:?}", result.payload);
            result.payload.to_string()
        }
        Err(error) => error.to_string(),
    };
    assert!(
        forwarded.contains("only the owner's own workers run service commands on the home kernel"),
        "expected Home owner-worker refusal proving worker forwarded home, got: {forwarded}"
    );
    let worker_still_archived = dispatch_json(&worker, json!({"ListArchivedSessions": null}))
        .await
        .unwrap();
    assert!(
        worker_still_archived["ArchivedSessionsListed"]["sessions"]
            .as_array()
            .expect("worker archived sessions")
            .iter()
            .any(|r| r["id"] == worker_room_id),
        "worker archived room must remain untouched"
    );

    // Leg B: With an authenticated owner-worker peer, the exact forwarded context lists and
    // restores HOME's archived Room, leaving WORKER's archived Room untouched.
    let worker_run = worker
        .app
        .lock()
        .await
        .providers()
        .get_run(&leased.worker_provider_run_id)
        .expect("leased worker run")
        .clone();
    let context = worker
        .runtime_state
        .leased_forward_context(&worker_run)
        .await
        .expect("leased forward context lookup")
        .expect("worker run must have a live leased forward context");
    let home_for_leased = fixture.home.with_relay_peer_authority(
        crate::runtime::relay_peer_authority::test_peer_authority("agent-worker"),
    );

    let home_listed = Box::pin(home_for_leased.dispatch_forwarded_meta_runtime_tool_call(
        context.clone(),
        "chariox.room.run_command".into(),
        command("list", json!({})),
    ))
    .await
    .expect("owner-worker forwarded `archived-rooms list` must resolve on home");
    assert!(home_listed.ok);
    let home_rooms = home_listed.payload["rooms"]
        .as_array()
        .expect("home archived rooms array");
    assert!(home_rooms.iter().any(|r| r["id"] == home_room_id));
    assert!(!home_rooms.iter().any(|r| r["id"] == worker_room_id));

    let restored = Box::pin(home_for_leased.dispatch_forwarded_meta_runtime_tool_call(
        context.clone(),
        "chariox.room.run_command".into(),
        command("restore", json!({"session_id": &home_room_id})),
    ))
    .await
    .expect("owner-worker forwarded `archived-rooms restore` must resolve on home");
    assert!(restored.ok);
    assert_eq!(restored.payload["restored"], true);
    assert_eq!(restored.payload["session"]["id"], home_room_id);

    let home_after = dispatch_json(&fixture.home, json!({"ListArchivedSessions": null}))
        .await
        .unwrap();
    assert!(
        !home_after["ArchivedSessionsListed"]["sessions"]
            .as_array()
            .expect("home archived sessions")
            .iter()
            .any(|r| r["id"] == home_room_id),
        "restored room must leave home archived list"
    );
    let worker_after = dispatch_json(&worker, json!({"ListArchivedSessions": null}))
        .await
        .unwrap();
    assert!(
        worker_after["ArchivedSessionsListed"]["sessions"]
            .as_array()
            .expect("worker archived sessions")
            .iter()
            .any(|r| r["id"] == worker_room_id),
        "worker archived room must remain untouched"
    );

    // Leg C: Explicit `machine` target passes home authority and enters home gateway forwarding.
    let reached = Box::pin(home_for_leased.dispatch_forwarded_meta_runtime_tool_call(
        context,
        "chariox.room.run_command".into(),
        command("list", json!({"machine": "second-machine"})),
    ))
    .await;
    let refused = match reached {
        Ok(result) if result.ok => None,
        Ok(result) => Some(result.payload.to_string()),
        Err(err) => Some(err.to_string()),
    };
    if let Some(text) = refused {
        assert!(
            !text.contains("only the owner's own workers")
                && !text.contains("only agents of this kernel's owner")
                && !text.contains("sudo"),
            "explicit machine target was blocked at authority instead of gateway lookup: {text}"
        );
    }

    fixture.stop().await;
}

#[test]
fn leased_agent_forwards_room_history_read_with_event_ref_home() {
    run_test(leased_room_history_read_scenario);
}

async fn leased_room_history_read_scenario() {
    std::env::set_var("CHARIOX_ROOM_AGENT_TOOLS", "1");
    let mut fixture = LiveWorker::start().await;
    let (_worker_state, worker) = start_agent_worker(&mut fixture).await;
    std::env::remove_var("CHARIOX_ROOM_AGENT_TOOLS");
    wait_for_agent_worker(&fixture).await;
    let marker = "wave3-leased-history-read-marker-9241";
    let leased = launch_leased_room_provider(&fixture, &worker, marker).await;
    let auth_token = worker
        .runtime_state
        .runtime_mcp_auth_token_for_provider_run(&leased.worker_provider_run_id)
        .expect("leased worker run auth token");

    let search = worker
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.history.search",
            json!({ "query": marker }),
        )
        .await
        .expect("leased provider history search must forward home");
    assert!(search.ok, "search payload: {:?}", search.payload);
    let event_ref = search.payload["hits"]
        .as_array()
        .and_then(|hits| hits.first())
        .and_then(|hit| hit["event_ref"].as_str())
        .expect("leased search must return an event_ref for the prompt")
        .to_string();

    // Provider -> worker -> live relay -> home using the advertised chariox.history.read event_ref contract.
    let read = worker
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.history.read",
            json!({ "event_ref": &event_ref }),
        )
        .await
        .expect("leased provider chariox.history.read must preserve event_ref across forwarding");
    assert!(read.ok, "history read payload: {:?}", read.payload);
    assert_eq!(read.payload["event"]["event_ref"], event_ref);
    assert!(
        read.payload["event"]["text"]
            .as_str()
            .is_some_and(|text| text.contains(marker)),
        "history read must return the prompt text: {:?}",
        read.payload
    );

    // Home forwarding also accepts canonical META_TURN_BLOB_TOOL with event_ref when room tools are enabled.
    let worker_run = worker
        .app
        .lock()
        .await
        .providers()
        .get_run(&leased.worker_provider_run_id)
        .expect("leased worker run")
        .clone();
    let context = worker
        .runtime_state
        .leased_forward_context(&worker_run)
        .await
        .expect("leased forward context lookup")
        .expect("worker run must have a live leased forward context");
    let home_for_leased = fixture.home.with_relay_peer_authority(
        crate::runtime::relay_peer_authority::test_peer_authority("agent-worker"),
    );
    let forwarded_canonical = Box::pin(home_for_leased.dispatch_forwarded_meta_runtime_tool_call(
        context,
        crate::transport::runtime_tools::META_TURN_BLOB_TOOL.into(),
        json!({ "event_ref": &event_ref }),
    ))
    .await
    .expect("forwarded canonical turn_blob from leased provider must resolve RoomHistoryReadArgs");
    assert!(
        forwarded_canonical.ok,
        "forwarded canonical payload: {:?}",
        forwarded_canonical.payload
    );
    assert_eq!(forwarded_canonical.payload["event"]["event_ref"], event_ref);

    // The removed blob_id/event_ref alias stays gone: chariox.history.read strictly rejects blob_id.
    let rejected = worker
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            "chariox.history.read",
            json!({ "blob_id": &event_ref }),
        )
        .await;
    assert!(
        rejected.is_err(),
        "chariox.history.read must reject blob_id without restoring the removed alias: {rejected:?}"
    );

    fixture.stop().await;
}
