// L13-P2 / RC1-RC6 + Row 598: an owner's room agent creates Rooms and deletes any of its owner's Rooms.
// Rooms from `world`: `room` (a -> {b -> {d}, s}, peer) and `other_room` (q), one owner.
use super::subtree::{error_text, launch, room_command, world, World};
use super::*;

fn created_room(result: &crate::transport::runtime_tools::RuntimeToolResult) -> String {
    result.payload["response"]["room"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("created room in {result:?}"))
        .to_owned()
}

async fn room_of(world: &World, id: &str) -> crate::session::RuntimeSession {
    world.app.lock().await.sessions().get_session(id).unwrap()
}

#[test]
fn rc1_an_owner_agent_creates_a_room_that_lists_like_a_web_one() {
    run_large_stack_async_test("room-create-rc1", rc1);
}
async fn rc1() {
    let world = world("room-create-rc1").await;
    let created = room_command(
        &world,
        "a",
        "room create --name Bench --provider dev-stub --model room-model --account-profile drill",
    )
    .await;
    assert!(created.ok, "{created:?}");
    let id = created_room(&created);
    let room = room_of(&world, &id).await;
    let home = room_of(&world, &world.room).await;
    assert_eq!(
        room.alias(),
        Some("bench"),
        "the kernel lower-cases Room names like every other Room"
    );
    assert_eq!(room.owner_user_id(), home.owner_user_id());
    // The same Project shape as a Room made from the web: the kernel's default Project.
    assert_eq!(room.project_id(), home.project_id());
    let defaults = room.agent_defaults();
    assert_eq!(defaults.provider, "dev-stub");
    assert_eq!(defaults.model.as_deref(), Some("room-model"));
    assert_eq!(defaults.account_profile.as_deref(), Some("drill"));
    assert_eq!(room.created_by_agent_id(), Some(world.ids["a"].as_str()));
    let listed = room_command(&world, "a", "room list").await;
    let ids = listed.payload["response"]["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|room| room["id"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(ids.contains(&id), "{ids:?}");
}

#[test]
fn rc1_session_new_and_create_are_room_create_and_name_a_project() {
    run_large_stack_async_test("room-create-alias", alias);
}
async fn alias() {
    let world = world("room-create-alias").await;
    let project = room_of(&world, &world.room).await.project_id().to_string();
    for command in [
        format!("session new --name ViaNew --project {project} --provider dev-stub"),
        format!("session create --name ViaCreate --project {project} --provider dev-stub"),
    ] {
        let created = room_command(&world, "a", &command).await;
        assert!(created.ok, "{command}: {created:?}");
        assert_eq!(
            room_of(&world, &created_room(&created))
                .await
                .project_id()
                .to_string(),
            project
        );
    }
    let unknown = room_command(&world, "a", "room create --project no-such-project").await;
    assert!(!unknown.ok, "{unknown:?}");
}

#[test]
fn rc2_the_creator_starts_an_agent_in_the_room_it_made() {
    run_large_stack_async_test("room-create-rc2", rc2);
}
async fn rc2() {
    let world = world("room-create-rc2").await;
    let created = room_command(
        &world,
        "a",
        "room create --name Spawned --provider dev-stub",
    )
    .await;
    assert!(created.ok, "{created:?}");
    let id = created_room(&created);
    let spawned = room_command(
        &world,
        "a",
        &format!("agent spawn worker --provider dev-stub --room {id}"),
    )
    .await;
    assert!(spawned.ok, "{spawned:?}");
    let agents = world.app.lock().await.agents().get_session_agents(&id);
    assert!(
        agents.iter().any(|agent| agent.alias() == Some("worker")),
        "the new Room holds the spawned agent: {agents:?}"
    );
}

#[test]
fn rc3_an_owners_agent_deletes_any_of_the_owners_rooms() {
    run_large_stack_async_test("room-create-rc3", rc3);
}
async fn rc3() {
    let mut world = world("room-create-rc3").await;
    let d = world.ids["d"].clone();
    let token = launch(&world.app, &world.room, &d).await;
    world.tokens.insert("d", token);
    // Row 598: any of the owner's agents may delete Rooms created by peers, descendants, or the owner.
    let by_b = created_room(&room_command(&world, "b", "room create --name ByB").await);
    let deleted_by_peer = room_command(&world, "peer", &format!("room delete {by_b}")).await;
    assert!(deleted_by_peer.ok, "{deleted_by_peer:?}");
    assert!(world
        .app
        .lock()
        .await
        .sessions()
        .get_session(&by_b)
        .is_err());

    // A descendant (d) deletes a Room created by a.
    let by_a = created_room(&room_command(&world, "a", "room create --name ByA").await);
    let deleted_by_d = room_command(&world, "d", &format!("room delete {by_a}")).await;
    assert!(deleted_by_d.ok, "{deleted_by_d:?}");
    assert!(world
        .app
        .lock()
        .await
        .sessions()
        .get_session(&by_a)
        .is_err());

    // An owner's agent deletes an owner-created Room (not created by any agent), and may also
    // delete its own owner-created Room (PA8 / Row 598).
    let deleted_other =
        room_command(&world, "a", &format!("room delete {}", world.other_room)).await;
    assert!(deleted_other.ok, "{deleted_other:?}");
    assert!(world
        .app
        .lock()
        .await
        .sessions()
        .get_session(&world.other_room)
        .is_err());

    let deleted_own = world
        .router
        .dispatch_authenticated_runtime_tool_call(
            &world.tokens["a"],
            "chariox.room.run_command",
            serde_json::json!({"command": format!("room delete {}", world.room)}),
        )
        .await;
    assert!(
        matches!(deleted_own, Err(DaemonError::AgentNotFound { .. }))
            || deleted_own.as_ref().is_ok_and(|result| result.ok),
        "deleting caller's own Room must delete it (and end the caller): {deleted_own:?}"
    );
    assert!(world
        .app
        .lock()
        .await
        .sessions()
        .get_session(&world.room)
        .is_err());
}

#[test]
fn rc3b_cross_room_owner_agents_delete_any_same_owner_room() {
    run_large_stack_async_test("room-create-rc3b", rc3b);
}
async fn rc3b() {
    let mut world = world("room-create-rc3b").await;
    // a (in `room`) starts xb in `other_room`; xb creates two Rooms.
    let spawned = room_command(
        &world,
        "a",
        &format!(
            "agent spawn xb --provider dev-stub --room {}",
            world.other_room
        ),
    )
    .await;
    assert!(spawned.ok, "{spawned:?}");
    let xb = world
        .app
        .lock()
        .await
        .agents()
        .get_session_agents(&world.other_room)
        .into_iter()
        .find(|agent| agent.alias() == Some("xb"))
        .expect("xb runs in the other Room")
        .id()
        .to_string();
    let token = launch(&world.app, &world.other_room, &xb).await;
    world.tokens.insert("xb", token);
    let by_xb_1 = created_room(&room_command(&world, "xb", "room create --name ByXb1").await);
    let by_xb_2 = created_room(&room_command(&world, "xb", "room create --name ByXb2").await);
    // Row 598: both a peer in the same owner's tree (peer) and an ancestor across Rooms (a)
    // can delete the owner's Rooms.
    let deleted_by_peer = room_command(&world, "peer", &format!("room delete {by_xb_1}")).await;
    assert!(deleted_by_peer.ok, "{deleted_by_peer:?}");
    assert!(world
        .app
        .lock()
        .await
        .sessions()
        .get_session(&by_xb_1)
        .is_err());
    let deleted_by_a = room_command(&world, "a", &format!("room delete {by_xb_2}")).await;
    assert!(deleted_by_a.ok, "{deleted_by_a:?}");
    assert!(world
        .app
        .lock()
        .await
        .sessions()
        .get_session(&by_xb_2)
        .is_err());
}

#[test]
fn rc3c_guest_non_owner_and_other_owner_room_deletes_stay_refused() {
    run_large_stack_async_test("room-create-rc3c", rc3c);
}
async fn rc3c() {
    let mut world = world("room-create-rc3c").await;
    let by_a = created_room(&room_command(&world, "a", "room create --name ByA").await);
    let foreign_room = {
        let mut app = world.app.lock().await;
        let ws = app
            .sessions()
            .get_session(&world.room)
            .unwrap()
            .workspace_id()
            .to_string();
        let (session, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(&ws, &ws).with_owner_user_id("other-owner"))
            .unwrap();
        session.id().to_string()
    };

    // An owner's agent cannot delete a Room owned by another user (refused by session membership
    // on the command path AND by authorize_room_delete as defense-in-depth).
    let refused_foreign = room_command(&world, "a", &format!("room delete {foreign_room}")).await;
    assert!(!refused_foreign.ok, "{refused_foreign:?}");
    let direct_foreign = world
        .router
        .runtime_state
        .authorize_room_agent_request(
            &world.ids["a"],
            &LocalDaemonRequest::DeleteSession(crate::local::DeleteSessionRequest {
                session_ref: foreign_room.clone(),
                workspace_id: None,
            }),
        )
        .unwrap_err()
        .to_string();
    assert!(direct_foreign.contains("owner"), "{direct_foreign}");
    assert_eq!(room_of(&world, &foreign_room).await.id(), foreign_room);

    // Guest-owned and non-owner agents cannot delete either owner-created or agent-created Rooms.
    for (alias, owner) in [("guest", "guest"), ("stranger", "someone-else")] {
        let agent = {
            let mut app = world.app.lock().await;
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&world.room, "dev-stub")
                        .with_alias(alias)
                        .with_owner_user_id(owner),
                )
                .unwrap()
        };
        let token = launch(&world.app, &world.room, agent.id()).await;
        world.tokens.insert(alias, token);
        for target in [world.other_room.clone(), by_a.clone(), world.room.clone()] {
            let refused = room_command(&world, alias, &format!("room delete {target}")).await;
            assert!(!refused.ok, "{alias} -> {target}: {refused:?}");
            let direct = world
                .router
                .runtime_state
                .authorize_room_agent_request(
                    agent.id(),
                    &LocalDaemonRequest::DeleteSession(crate::local::DeleteSessionRequest {
                        session_ref: target.clone(),
                        workspace_id: None,
                    }),
                )
                .unwrap_err()
                .to_string();
            assert!(
                direct.contains("owner"),
                "{alias} direct -> {target}: {direct}"
            );
            assert_eq!(room_of(&world, &target).await.id(), target);
        }
    }

    // An owner's agent driven by a guest-submitted prompt cannot delete any Room.
    let guest_driven_token = {
        let mut app = world.app.lock().await;
        let mut room = app.session_state_store().get_session(&world.room).unwrap();
        room.add_member("guest-user", None, crate::session::CollaborationLevel::Full);
        app.sessions_mut().restore_session(room);
        let guest_driven = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(&world.room, "dev-stub").with_alias("guest-driven"),
            )
            .unwrap();
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    &world.room,
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "room-model",
                )
                .with_agent_id(guest_driven.id()),
            )
            .unwrap();
        let token = run.runtime_mcp_auth_token().unwrap().to_owned();
        app.update_provider_run_projection(run);
        let guest_attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::for_user(
                &world.room,
                "guest-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                "guest-user",
            ))
            .unwrap();
        let outcome = app
            .submit_prompt(
                &world.room,
                guest_attachment.id(),
                Some(guest_driven.id()),
                "delete room",
                Vec::new(),
            )
            .unwrap();
        assert!(
            matches!(
                outcome,
                crate::session::PromptSubmissionOutcome::Started { ref prompt }
                    if prompt.source_user_id() == Some("guest-user")
            ),
            "expected guest prompt to start as active turn: {outcome:?}"
        );
        token
    };
    world.tokens.insert("guest-driven", guest_driven_token);
    for target in [world.other_room.clone(), by_a.clone()] {
        let refused = room_command(&world, "guest-driven", &format!("room delete {target}")).await;
        assert!(!refused.ok, "guest prompt -> {target}: {refused:?}");
        assert!(
            error_text(&refused).contains("owner"),
            "guest prompt -> {target}: {refused:?}"
        );
        assert_eq!(room_of(&world, &target).await.id(), target);
    }
}

#[test]
fn rc4_a_guest_and_a_non_owner_agent_cannot_create_a_room() {
    run_large_stack_async_test("room-create-rc4", rc4);
}
async fn rc4() {
    let mut world = world("room-create-rc4").await;
    for (alias, owner) in [("guest", "guest"), ("stranger", "someone-else")] {
        let agent = {
            let mut app = world.app.lock().await;
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&world.room, "dev-stub")
                        .with_alias(alias)
                        .with_owner_user_id(owner),
                )
                .unwrap()
        };
        let token = launch(&world.app, &world.room, agent.id()).await;
        world.tokens.insert(alias, token);
        let before = world.app.lock().await.sessions().list_sessions().len();
        let refused = room_command(&world, alias, "room create --name Nope").await;
        assert!(!refused.ok, "{alias}: {refused:?}");
        assert!(
            error_text(&refused).contains("owner"),
            "{alias}: the refusal names who can: {refused:?}"
        );
        assert_eq!(
            world.app.lock().await.sessions().list_sessions().len(),
            before,
            "{alias} created nothing"
        );
    }
}

#[test]
fn rc6_attach_use_and_delete_of_sessions_stay_denied() {
    run_large_stack_async_test("room-create-rc6", rc6);
}
async fn rc6() {
    let world = world("room-create-rc6").await;
    for command in [
        format!("session attach {}", world.other_room),
        format!("session use {}", world.other_room),
        format!("session delete {}", world.other_room),
    ] {
        let refused = room_command(&world, "a", &command).await;
        assert!(!refused.ok, "{command}: {refused:?}");
    }
    assert_eq!(
        room_of(&world, &world.other_room).await.id(),
        world.other_room
    );
}

#[test]
fn row1291_room_create_no_default_agent_leaves_only_spawned_agent() {
    run_large_stack_async_test("row1291-room-create-no-default", || async {
        let world = world("row1291-room-create-no-default").await;
        let created = room_command(
            &world,
            "a",
            "room create --name Dedicated --no-default-agent --provider dev-stub",
        )
        .await;
        assert!(created.ok, "{created:?}");
        let id = created_room(&created);
        assert!(
            world
                .app
                .lock()
                .await
                .agents()
                .get_session_agents(&id)
                .is_empty(),
            "room create --no-default-agent must not spawn an idle default agent"
        );
        let spawned = room_command(
            &world,
            "a",
            &format!("agent spawn specialist --provider dev-stub --room {id}"),
        )
        .await;
        assert!(spawned.ok, "{spawned:?}");
        let agents = world.app.lock().await.agents().get_session_agents(&id);
        assert_eq!(
            agents.len(),
            1,
            "only the requested agent should exist: {agents:?}"
        );
        assert_eq!(agents[0].alias(), Some("specialist"));
    });
}

#[test]
fn row1291_room_creator_deletes_default_idle_agent_even_with_lower_permission() {
    run_large_stack_async_test("row1291-creator-delete-ownership", || async {
        let mut world = world("row1291-creator-delete-ownership").await;
        let low = {
            let mut app = world.app.lock().await;
            let owner = app
                .sessions()
                .get_session(&world.room)
                .unwrap()
                .owner_user_id()
                .to_string();
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&world.room, "dev-stub")
                        .with_alias("low-creator")
                        .with_owner_user_id(owner)
                        .with_permission_level_override(
                            crate::provider::AgentPermissionLevel::Required,
                        )
                        .with_execution_mode_override(crate::provider::AgentExecutionMode::Plan),
                )
                .unwrap()
        };
        let low_token = launch(&world.app, &world.room, low.id()).await;
        world.tokens.insert("low", low_token);

        // `low` creates a Room whose default idle agent inherits the Room's default permissions.
        let created = room_command(
            &world,
            "low",
            "room create --name Elevated --provider dev-stub",
        )
        .await;
        assert!(created.ok, "{created:?}");
        let id = created_room(&created);
        let default_agents = world.app.lock().await.agents().get_session_agents(&id);
        assert_eq!(default_agents.len(), 1, "{default_agents:?}");
        let idle = &default_agents[0];

        // Cross-room ListAgents and ListDescendants (used by `chariox agent delete --session`)
        // plus DestroyAgent are admitted for the Room's creator.
        assert!(world
            .router
            .runtime_state()
            .authorize_room_agent_request(
                low.id(),
                &LocalDaemonRequest::ListAgents(crate::local::ListAgentsRequest {
                    session_id: id.clone(),
                }),
            )
            .is_ok());
        assert!(world
            .router
            .runtime_state()
            .authorize_room_agent_request(
                low.id(),
                &LocalDaemonRequest::ListDescendants(crate::local::ListDescendantsRequest {
                    session_id: id.clone(),
                    agent_id: idle.id().into(),
                }),
            )
            .is_ok());

        let deleted = room_command(
            &world,
            "low",
            &format!("agent delete {} --room {id}", idle.id()),
        )
        .await;
        assert!(
            deleted.ok,
            "Room creator must be able to remove its Room's default idle agent: {deleted:?}"
        );
        assert!(
            world
                .app
                .lock()
                .await
                .agents()
                .get_session_agents(&id)
                .is_empty(),
            "default idle agent must be gone"
        );

        // A guest/other-owner agent still cannot list or inspect agents in that Room.
        let guest = {
            let mut app = world.app.lock().await;
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&world.room, "dev-stub")
                        .with_alias("guest-observer")
                        .with_owner_user_id("other-owner"),
                )
                .unwrap()
        };
        assert!(world
            .router
            .runtime_state()
            .authorize_room_agent_request(
                guest.id(),
                &LocalDaemonRequest::ListAgents(crate::local::ListAgentsRequest {
                    session_id: id.clone(),
                }),
            )
            .is_err());
    });
}

#[test]
fn row1291_agent_delete_accepts_room_with_local_kernel_and_rejects_guest_remote_kernel() {
    run_large_stack_async_test("row1291-delete-kernel-flag", || async {
        let mut world = world("row1291-delete-kernel-flag").await;
        let local_kernel = world.app.lock().await.config().daemon_id.clone();
        let created = room_command(
            &world,
            "a",
            "room create --name WithKernelFlag --provider dev-stub",
        )
        .await;
        assert!(created.ok, "{created:?}");
        let id = created_room(&created);
        let idle = world.app.lock().await.agents().get_session_agents(&id)[0]
            .id()
            .to_string();

        let deleted = room_command(
            &world,
            "a",
            &format!("agent delete {idle} --room {id} --kernel {local_kernel}"),
        )
        .await;
        assert!(
            deleted.ok,
            "local --kernel on agent delete must succeed: {deleted:?}"
        );
        assert!(world
            .app
            .lock()
            .await
            .agents()
            .get_session_agents(&id)
            .is_empty());

        let guest = {
            let mut app = world.app.lock().await;
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&world.room, "dev-stub")
                        .with_alias("guest-del")
                        .with_owner_user_id("guest"),
                )
                .unwrap()
        };
        let guest_token = launch(&world.app, &world.room, guest.id()).await;
        world.tokens.insert("guest-del", guest_token);
        let refused = room_command(
            &world,
            "guest-del",
            &format!("agent delete agent-1 --room {id} --kernel remote-studio"),
        )
        .await;
        assert!(!refused.ok, "{refused:?}");
        assert!(
            error_text(&refused).contains("owner"),
            "guest remote kernel delete must fail with owner/guest refusal, not usage error: {refused:?}"
        );
    });
}
