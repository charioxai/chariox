// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// `chariox.room.run_command` arguments for `<family> <action> '<json>'`.
fn command(family: &str, action: &str, arguments: serde_json::Value) -> serde_json::Value {
    json!({ "command": format!("{family} {action} '{arguments}'") })
}

/// A refusal's text, whether it came back as an error or as a failed command result.
fn refusal(
    result: Result<crate::transport::runtime_tools::RuntimeToolResult, crate::error::DaemonError>,
) -> String {
    match result {
        Ok(result) => {
            assert!(!result.ok, "expected a refusal, got {:?}", result.payload);
            result.payload.to_string()
        }
        Err(error) => error.to_string(),
    }
}

#[test]
fn leased_agent_forwards_voice_settings_and_slices_home_and_supports_machine_target() {
    run_test(leased_voice_slices_scenario);
}

async fn leased_voice_slices_scenario() {
    // Room commands are room agent tools: both kernels run with them on, the env loader's default.
    std::env::set_var("CHARIOX_ROOM_AGENT_TOOLS", "1");
    let mut fixture = LiveWorker::start().await;
    let (worker_state, worker) = start_agent_worker(&mut fixture).await;
    std::env::remove_var("CHARIOX_ROOM_AGENT_TOOLS");
    wait_for_agent_worker(&fixture).await;
    let leased = launch_leased_room_provider(
        &fixture,
        &worker,
        "keep the leased provider live for voice settings and slices forwarding",
    )
    .await;

    // Give home and worker distinct non-secret voice/dictation settings.
    dispatch_json(
        &fixture.home,
        json!({"Dictation": {"command": {"op": "set_service", "service": "openai"}}}),
    )
    .await
    .unwrap();
    dispatch_json(
        &fixture.home,
        json!({"Dictation": {"command": {"op": "set_languages", "languages": ["fr"], "auto_detect": false}}}),
    )
    .await
    .unwrap();
    dispatch_json(
        &fixture.home,
        json!({"Voice": {"command": {"op": "set_service", "service": "openai"}}}),
    )
    .await
    .unwrap();
    dispatch_json(
        &fixture.home,
        json!({"Voice": {"command": {"op": "set_language", "language": "fr"}}}),
    )
    .await
    .unwrap();

    dispatch_json(
        &worker,
        json!({"Dictation": {"command": {"op": "set_service", "service": "elevenlabs"}}}),
    )
    .await
    .unwrap();
    dispatch_json(
        &worker,
        json!({"Dictation": {"command": {"op": "set_languages", "languages": ["de"], "auto_detect": false}}}),
    )
    .await
    .unwrap();
    dispatch_json(
        &worker,
        json!({"Voice": {"command": {"op": "set_service", "service": "elevenlabs"}}}),
    )
    .await
    .unwrap();
    dispatch_json(
        &worker,
        json!({"Voice": {"command": {"op": "set_language", "language": "de"}}}),
    )
    .await
    .unwrap();

    // Give home and worker distinct Slice inventories.
    let home_slice_id = dispatch_json(
        &fixture.home,
        json!({"CreateSlice": {
            "name": "home-slice-1",
            "backend": "local_docker",
            "display_mode": "headless",
            "workspace_id": fixture.home_state.worktree.path().to_string_lossy(),
            "worktree_id": fixture.home_state.worktree.path().to_string_lossy()
        }}),
    )
    .await
    .unwrap()["SliceCreated"]["slice"]["id"]
        .as_str()
        .expect("home slice id")
        .to_string();

    let worker_slice_id = dispatch_json(
        &worker,
        json!({"CreateSlice": {
            "name": "worker-slice-1",
            "backend": "local_docker",
            "display_mode": "headless",
            "workspace_id": worker_state.worktree.path().to_string_lossy(),
            "worktree_id": worker_state.worktree.path().to_string_lossy()
        }}),
    )
    .await
    .unwrap()["SliceCreated"]["slice"]["id"]
        .as_str()
        .expect("worker slice id")
        .to_string();

    let auth_token = worker
        .runtime_state
        .runtime_mcp_auth_token_for_provider_run(&leased.worker_provider_run_id)
        .expect("leased worker run auth token");

    // Leg A: the worker forwards a leased run's `voice` and `slices` commands over the live relay
    // to Home instead of acting on the worker. On the self-hosted test relay (no Cloud owner
    // identity), Home's owner-worker gate refuses both and leaves worker state untouched.
    for arguments in [
        command("voice", "set_language", json!({"language": "es"})),
        command("slices", "list", json!({})),
    ] {
        let forwarded = refusal(
            worker
                .dispatch_authenticated_runtime_tool_call(
                    &auth_token,
                    "chariox.room.run_command",
                    arguments.clone(),
                )
                .await,
        );
        assert!(
            forwarded.contains("only the owner's own workers run service commands on the home kernel"),
            "expected Home owner-worker refusal proving the worker forwarded {arguments} home, got: {forwarded}"
        );
    }
    let worker_dict_still_de =
        dispatch_json(&worker, json!({"Dictation": {"command": {"op": "status"}}}))
            .await
            .unwrap();
    assert_eq!(
        worker_dict_still_de["Dictation"]["result"]["status"]["languages"],
        json!(["de"]),
        "worker dictation settings must never be mutated by a leased agent's home call"
    );

    // Leg B: With an authenticated owner-worker peer (Cloud same-owner relay peer), the exact
    // forwarded context from the worker resolves against HOME's distinct settings & slices.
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

    let home_voice = Box::pin(home_for_leased.dispatch_forwarded_meta_runtime_tool_call(
        context.clone(),
        "chariox.room.run_command".into(),
        command("voice", "get", json!({})),
    ))
    .await
    .expect("owner-worker forwarded `voice get` must resolve on home");
    assert!(home_voice.ok);
    assert_eq!(
        home_voice.payload["dictation"]["Dictation"]["result"]["status"]["service"],
        "openai"
    );
    assert_eq!(
        home_voice.payload["dictation"]["Dictation"]["result"]["status"]["languages"],
        json!(["fr"])
    );
    assert_eq!(
        home_voice.payload["voice"]["Voice"]["result"]["status"]["service"],
        "openai"
    );

    let set_es = Box::pin(home_for_leased.dispatch_forwarded_meta_runtime_tool_call(
        context.clone(),
        "chariox.room.run_command".into(),
        command("voice", "set_language", json!({"language": "es"})),
    ))
    .await
    .expect("owner-worker forwarded `voice set_language` must mutate home");
    assert!(set_es.ok);
    let home_dict = dispatch_json(
        &fixture.home,
        json!({"Dictation": {"command": {"op": "status"}}}),
    )
    .await
    .unwrap();
    assert_eq!(
        home_dict["Dictation"]["result"]["status"]["languages"],
        json!(["es"])
    );
    let worker_dict = dispatch_json(&worker, json!({"Dictation": {"command": {"op": "status"}}}))
        .await
        .unwrap();
    assert_eq!(
        worker_dict["Dictation"]["result"]["status"]["languages"],
        json!(["de"])
    );

    let home_slices = Box::pin(home_for_leased.dispatch_forwarded_meta_runtime_tool_call(
        context.clone(),
        "chariox.room.run_command".into(),
        command("slices", "list", json!({})),
    ))
    .await
    .expect("owner-worker forwarded `slices list` must resolve on home");
    assert!(home_slices.ok);
    let home_slice_list = home_slices.payload["SlicesListed"]["slices"]
        .as_array()
        .expect("home slices array");
    assert!(home_slice_list
        .iter()
        .any(|s| s["id"] == home_slice_id && s["name"] == "home-slice-1"));
    assert!(!home_slice_list
        .iter()
        .any(|s| s["name"] == "worker-slice-1"));
    let _ = worker_slice_id;

    // Leg C: An explicit `machine` target on a leased command passes home authority and enters
    // the home kernel's gateway forwarding path (never refused as unauthorized/sudo/local).
    for arguments in [
        command("voice", "get", json!({"machine": "second-machine"})),
        command("slices", "list", json!({"machine": "second-machine"})),
    ] {
        let reached = Box::pin(home_for_leased.dispatch_forwarded_meta_runtime_tool_call(
            context.clone(),
            "chariox.room.run_command".into(),
            arguments.clone(),
        ))
        .await;
        let text = match reached {
            Ok(result) if result.ok => None,
            Ok(result) => Some(result.payload.to_string()),
            Err(err) => Some(err.to_string()),
        };
        if let Some(text) = text {
            assert!(
                !text.contains("only the owner's own workers")
                    && !text.contains("only agents of this kernel's owner")
                    && !text.contains("sudo"),
                "explicit machine target for {arguments} was blocked at authority instead of gateway lookup: {text}"
            );
        }
    }

    fixture.stop().await;
}
