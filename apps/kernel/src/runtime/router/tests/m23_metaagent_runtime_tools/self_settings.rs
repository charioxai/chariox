// An agent changes its own settings through the room command, inside the agent tree's policy;
// row 405: the owner's agents change each other's settings within their own authority.
// Tree from `world`: a -> {b -> {d}, s}.
use super::subtree::{error_text, room_command, world, World};
use super::*;

async fn model_of(world: &World, agent: &str) -> Option<String> {
    world
        .app
        .lock()
        .await
        .agents()
        .get_agent(&world.ids[agent])
        .unwrap()
        .model()
        .map(str::to_string)
}

#[test]
fn an_agent_changes_its_own_model_with_the_room_command() {
    run_large_stack_async_test(
        "self-settings-own-model",
        an_agent_changes_its_own_model_with_the_room_command_body,
    );
}

async fn an_agent_changes_its_own_model_with_the_room_command_body() {
    let world = world("self-settings-own-model").await;

    let result = room_command(
        &world,
        "b",
        "agent settings set --model m-x --reason 'needs more depth'",
    )
    .await;

    assert!(result.ok, "{result:?}");
    assert_eq!(
        result.payload["response"]["type"], "AgentSettingsChanged",
        "{result:?}"
    );
    assert_eq!(result.payload["response"]["settings"]["model"], "m-x");
    // The agent makes the call during its own turn, so the change reaches its process at the
    // step that ends this call.
    assert_eq!(result.payload["response"]["status"], "applied, continuing");
    assert_eq!(model_of(&world, "b").await.as_deref(), Some("m-x"));
}

#[test]
fn an_agent_reaches_itself_below_and_the_owners_peers_within_its_own_authority() {
    run_large_stack_async_test(
        "self-settings-reach",
        an_agent_reaches_itself_below_and_the_owners_peers_within_its_own_authority_body,
    );
}

async fn an_agent_reaches_itself_below_and_the_owners_peers_within_its_own_authority_body() {
    let world = world("self-settings-reach").await;
    // The agent above chooses a child's settings.
    let above = room_command(&world, "a", "agent settings set b --model m-below").await;
    assert!(above.ok, "{above:?}");
    assert_eq!(model_of(&world, "b").await.as_deref(), Some("m-below"));

    // Row 405 (PA11): another of the owner's agents at the same authority changes a peer's
    // profile and config through the Room command.
    let peer = room_command(&world, "b", "agent settings set s --model m-peer").await;
    assert!(peer.ok, "{peer:?}");
    assert_eq!(model_of(&world, "s").await.as_deref(), Some("m-peer"));
    let peer_config = room_command(&world, "b", "agent settings set s --mode plan").await;
    assert!(peer_config.ok, "{peer_config:?}");

    // A child still cannot reach the agent above it.
    let refused = room_command(&world, "b", "agent settings set a --model m-y").await;
    assert!(!refused.ok, "b must not change a: {refused:?}");
    assert!(!error_text(&refused).is_empty(), "{refused:?}");

    // A peer sets another agent only within its own authority.
    for target in ["b", "s"] {
        let required = room_command(
            &world,
            "a",
            &format!("agent settings set {target} --permission required"),
        )
        .await;
        assert!(required.ok, "{required:?}");
    }
    let raised = room_command(&world, "b", "agent settings set s --permission yolo").await;
    assert!(!raised.ok, "b raised s above itself: {raised:?}");
    assert!(
        error_text(&raised).contains("you cannot set s above that"),
        "{raised:?}"
    );
    // b runs in build mode, so s back to build is within b's own authority.
    let back = room_command(&world, "b", "agent settings set s --mode build").await;
    assert!(back.ok, "{back:?}");
}

#[test]
fn an_agent_cannot_take_its_own_usage_limit_decision() {
    run_large_stack_async_test(
        "self-settings-resume",
        an_agent_cannot_take_its_own_usage_limit_decision_body,
    );
}

async fn an_agent_cannot_take_its_own_usage_limit_decision_body() {
    let world = world("self-settings-resume").await;

    let own = room_command(&world, "b", "agent resume b").await;
    assert!(!own.ok, "{own:?}");

    let not_stopped = room_command(&world, "a", "agent resume b").await;
    assert!(!not_stopped.ok, "{not_stopped:?}");
    assert!(
        error_text(&not_stopped).contains("not stopped by a usage limit"),
        "{not_stopped:?}"
    );
}

#[test]
fn agent_profile_turn_end_reports_pending_to_the_cli_and_requesting_agent() {
    run_large_stack_async_test("settings-at-turn-end", || async {
        let world = world("settings-at-turn-end").await;
        let result = room_command(
            &world,
            "b",
            "agent settings set --model m-next --at-turn-end",
        )
        .await;
        assert!(result.ok, "{result:?}");
        assert_eq!(
            result.payload["response"]["status"],
            "pending until this turn ends"
        );
        assert_ne!(model_of(&world, "b").await.as_deref(), Some("m-next"));

        let read = room_command(&world, "b", "agent settings").await;
        assert!(read.ok, "{read:?}");
        assert_eq!(read.payload["response"]["pending"]["model"], "m-next");

        let read = LocalDaemonRequest::GetAgentSettings(crate::local::GetAgentSettingsRequest {
            session_id: Some(world.room.clone()),
            agent: "b".into(),
        });
        let command = KernelCommand::from_local_request("read-agent-settings", None, None, &read);
        let LocalDaemonResponse::AgentSettings { agent } =
            world.router.dispatch(command, read).await.unwrap()
        else {
            panic!("the CLI can read the sub-agent's settings");
        };
        assert_eq!(agent.id, world.ids["b"]);
        assert_eq!(
            agent.pending_profile.unwrap().model.as_deref(),
            Some("m-next")
        );

        // Row 405 (agent parity): another of the owner's agents reads a peer's settings.
        let peer = room_command(&world, "b", "agent settings s").await;
        assert!(peer.ok, "{peer:?}");
    });
}

#[test]
fn row534_agent_reads_own_and_peer_usage_through_room_command() {
    run_large_stack_async_test(
        "row534-room-usage",
        row534_agent_reads_own_and_peer_usage_through_room_command_body,
    );
}

async fn row534_agent_reads_own_and_peer_usage_through_room_command_body() {
    let world = world("row534-room-usage").await;
    let now = crate::session::unix_epoch_ms();
    world
        .app
        .lock()
        .await
        .operational_history_store()
        .save_model_usage_with_account(
            &world.room,
            &world.ids["s"],
            "p-s",
            "r-s",
            "codex",
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some("api-key"),
            now.saturating_sub(10 * 60_000),
            &[crate::provider::ModelTurnUsage {
                model: "gpt-6.2-sol".into(),
                tokens: crate::provider::ModelTokenCounts {
                    input_tokens: 15_000,
                    output_tokens: 3_000,
                    cached_input_tokens: 0,
                    cache_write_input_tokens: 0,
                },
            }],
        )
        .unwrap();

    let own = room_command(&world, "b", "agent usage self").await;
    assert!(own.ok, "{own:?}");
    assert_eq!(
        own.payload["response"]["snapshot"]["agent_id"],
        world.ids["b"]
    );

    let peer = room_command(&world, "b", "agent usage s").await;
    assert!(peer.ok, "{peer:?}");
    assert_eq!(
        peer.payload["response"]["snapshot"]["agent_id"],
        world.ids["s"]
    );
    assert_eq!(
        peer.payload["response"]["snapshot"]["consumption"]["total_tokens"],
        18_000
    );
    assert_eq!(
        peer.payload["response"]["snapshot"]["consumption"]["unit_kind"],
        "credit"
    );
}
