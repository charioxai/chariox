// Row 482: an owner's agent puts away a stale finished or errored agent with `agent hide`, as the
// owner does in the web app. A hidden agent leaves the Room's agent lists unless the caller asks
// for it, and stays readable.

use super::*;
use crate::agent::AgentState;

async fn tool(world: &World, who: &str, name: &str, args: serde_json::Value) -> RuntimeToolResult {
    world
        .router
        .dispatch_authenticated_runtime_tool_call(&world.tokens[who], name, args)
        .await
        .unwrap()
}

/// The hidden flag of `who` in a listing, `None` when it is not listed.
fn listed(rows: &serde_json::Value, id: &str) -> Option<bool> {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .map(|row| row["hidden"] == true)
}

async fn session_agents(world: &World, include_history: bool) -> serde_json::Value {
    let args = if include_history {
        serde_json::json!({"include_history": true})
    } else {
        serde_json::json!({})
    };
    let result = tool(world, "a", "chariox.list_session_agents", args).await;
    assert!(result.ok, "{result:?}");
    result.payload["agents"].clone()
}

async fn agent_list(world: &World, command: &str) -> serde_json::Value {
    let result = room_command(world, "a", command).await;
    assert!(result.ok, "{result:?}");
    assert_eq!(
        result.payload["response"]["type"], "AgentsListed",
        "{result:?}"
    );
    result.payload["response"]["agents"].clone()
}

async fn hidden_in_room(world: &World, who: &str) -> bool {
    world
        .app
        .lock()
        .await
        .agents()
        .get_agent(&world.ids[who])
        .unwrap()
        .hidden()
}

#[test]
fn an_agent_hides_a_finished_or_errored_agent_and_the_lists_leave_it_out() {
    run_large_stack_async_test("owner-hide-finished", hides_finished_and_errored);
}

async fn hides_finished_and_errored() {
    let mut world = world("owner-hide-finished").await;
    // Room agents of an ended run: `old` finished (idle, no prompt), `broken` errored.
    for (alias, state) in [("old", AgentState::Idle), ("broken", AgentState::Error)] {
        let mut app = world.app.lock().await;
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(CreateAgentRequest::new(&world.room, "dev-stub").with_alias(alias))
            .unwrap();
        app.agents().set_agent_state(agent.id(), state).unwrap();
        drop(app);
        world.ids.insert(alias, agent.id().to_owned());
    }
    for who in ["old", "broken"] {
        let id = world.ids[who].clone();
        let hidden = room_command(&world, "a", &format!("agent hide {who}")).await;
        assert!(hidden.ok, "{hidden:?}");
        assert_eq!(
            hidden.payload["response"]["type"], "AgentHidden",
            "{hidden:?}"
        );
        assert_eq!(hidden.payload["response"]["agent"]["id"], id, "{hidden:?}");
        assert!(hidden_in_room(&world, who).await, "{who} is hidden");

        assert_eq!(listed(&session_agents(&world, false).await, &id), None);
        assert_eq!(listed(&session_agents(&world, true).await, &id), Some(true));
        assert_eq!(listed(&agent_list(&world, "agent list").await, &id), None);
        assert_eq!(
            listed(&agent_list(&world, "agent list --hidden").await, &id),
            Some(true)
        );
        let read = tool(
            &world,
            "a",
            "chariox.get_session_agent",
            serde_json::json!({"agent": id}),
        )
        .await;
        assert!(read.ok, "a hidden agent stays readable: {read:?}");
    }
    // A finished child the caller spawned is put away the same way.
    let hidden = room_command(&world, "a", "agent hide s").await;
    assert!(hidden.ok, "{hidden:?}");
    assert_eq!(
        listed(&session_agents(&world, false).await, &world.ids["s"]),
        None
    );
    assert_eq!(
        listed(&session_agents(&world, true).await, &world.ids["s"]),
        Some(true)
    );
    // Agents nobody hid stay in the default lists.
    for stays in ["a", "b", "d", "peer"] {
        assert_eq!(
            listed(&session_agents(&world, false).await, &world.ids[stays]),
            Some(false)
        );
    }

    let shown = room_command(&world, "a", "agent show old").await;
    assert!(shown.ok, "{shown:?}");
    assert!(!hidden_in_room(&world, "old").await);
    assert_eq!(
        listed(&session_agents(&world, false).await, &world.ids["old"]),
        Some(false)
    );
    assert_eq!(
        listed(&agent_list(&world, "agent list").await, &world.ids["old"]),
        Some(false)
    );
    let unhidden = room_command(&world, "a", "agent unhide broken").await;
    assert!(unhidden.ok, "{unhidden:?}");
    assert!(!hidden_in_room(&world, "broken").await);
}

#[test]
fn an_agent_never_hides_another_owners_agent() {
    run_large_stack_async_test("owner-hide-guest", refuses_another_owner);
}

async fn refuses_another_owner() {
    let mut world = world("owner-hide-guest").await;
    let guest = {
        let mut app = world.app.lock().await;
        let mut room = app.session_state_store().get_session(&world.room).unwrap();
        room.add_member("guest", None, crate::session::CollaborationLevel::Full);
        app.sessions_mut().restore_session(room);
        crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(&world.room, "dev-stub")
                    .with_alias("guest-agent")
                    .with_owner_user_id("guest"),
            )
            .unwrap()
    };
    world.ids.insert("guest", guest.id().to_owned());
    let refused = room_command(&world, "a", &format!("agent hide {}", guest.id())).await;
    assert!(!refused.ok, "{refused:?}");
    assert!(!hidden_in_room(&world, "guest").await);
    let usage = room_command(&world, "a", "agent hide").await;
    assert!(!usage.ok, "{usage:?}");
    assert!(
        error_text(&usage).contains("usage: agent hide"),
        "{usage:?}"
    );
}

#[test]
fn a_hidden_agent_with_active_or_queued_prompt_stays_listed_and_flagged_hidden() {
    run_large_stack_async_test("owner-hide-working", working_hidden_stays_listed);
}

async fn working_hidden_stays_listed() {
    let mut world = world("owner-hide-working").await;
    for alias in ["idle-room", "queued-room"] {
        let mut app = world.app.lock().await;
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(CreateAgentRequest::new(&world.room, "dev-stub").with_alias(alias))
            .unwrap();
        drop(app);
        world.ids.insert(alias, agent.id().to_owned());
    }
    // Give `peer` (room agent) and `b` (child) real active prompts through `prompt`.
    for working in ["peer", "b"] {
        let sent = room_command(&world, "a", &format!("prompt {working} keep working")).await;
        assert!(sent.ok, "{working}: {sent:?}");
    }
    // Hide the two working agents and the two idle ones (`idle-room` and child `s`).
    for who in ["peer", "b", "idle-room", "s", "queued-room"] {
        let hidden = room_command(&world, "a", &format!("agent hide {who}")).await;
        assert!(hidden.ok, "{who}: {hidden:?}");
        assert!(hidden_in_room(&world, who).await, "{who} is hidden");
    }

    // Working hidden agents stay in default lists, flagged `hidden: true`.
    assert_eq!(
        listed(&session_agents(&world, false).await, &world.ids["peer"]),
        Some(true),
        "busy hidden room agent must stay in list_session_agents"
    );
    assert_eq!(
        listed(&agent_list(&world, "agent list").await, &world.ids["peer"]),
        Some(true),
        "busy hidden room agent must stay in agent list"
    );
    assert_eq!(
        listed(&session_agents(&world, false).await, &world.ids["b"]),
        Some(true),
        "busy hidden child must stay in list_session_agents"
    );

    // Idle hidden agents stay out of default lists, and appear in history / --hidden.
    assert_eq!(
        listed(
            &session_agents(&world, false).await,
            &world.ids["idle-room"]
        ),
        None
    );
    assert_eq!(
        listed(
            &agent_list(&world, "agent list").await,
            &world.ids["idle-room"]
        ),
        None
    );
    assert_eq!(
        listed(&session_agents(&world, true).await, &world.ids["idle-room"]),
        Some(true)
    );
    assert_eq!(
        listed(
            &agent_list(&world, "agent list --hidden").await,
            &world.ids["idle-room"]
        ),
        Some(true)
    );
    assert_eq!(
        listed(&session_agents(&world, false).await, &world.ids["s"]),
        None
    );
    assert_eq!(
        listed(&session_agents(&world, true).await, &world.ids["s"]),
        Some(true)
    );

    // A hidden agent with a queued prompt (and no active prompt) also stays listed, flagged hidden.
    assert_eq!(
        listed(
            &session_agents(&world, false).await,
            &world.ids["queued-room"]
        ),
        None
    );
    {
        let app = world.app.lock().await;
        let queued = crate::session::PromptQueueItem::new(
            "prompt-queued-hidden",
            "att-queued-hidden",
            &world.ids["queued-room"],
            "queued work",
            crate::session::PromptStatus::Queued,
        );
        let session = app
            .session_state_store()
            .mirror_agent_prompt_state(
                &world.room,
                &world.ids["queued-room"],
                None,
                std::collections::VecDeque::from([queued]),
            )
            .unwrap();
        app.prompt_state_owner().restore_session_state(&session);
    }
    assert_eq!(
        listed(
            &session_agents(&world, false).await,
            &world.ids["queued-room"]
        ),
        Some(true),
        "hidden agent with queued prompt must stay in list_session_agents"
    );
    assert_eq!(
        listed(
            &agent_list(&world, "agent list").await,
            &world.ids["queued-room"]
        ),
        Some(true),
        "hidden agent with queued prompt must stay in agent list"
    );
}
