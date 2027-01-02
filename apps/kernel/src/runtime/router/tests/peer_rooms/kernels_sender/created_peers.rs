// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Ending, closing, archiving, or deleting an agent or its room ends only what lives in that same
//! room: peers a room agent created in other rooms (on this kernel or another) stay alive, and the
//! creator's `created_peers` link is released once the creator or its room is deleted.
use super::follow::offline::{link_stopped, relay_error, restarted};
use super::*;
use crate::local::{
    DeleteSessionRequest, DestroyAgentRequest, EndSessionRequest, LocalDaemonRequest,
    RestoreSessionRequest,
};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};

/// Deletes `agent` of `room` the way the owner's `agent delete` does.
async fn delete_agent(router: &CommandRouter, room: &str, agent: &str) {
    dispatch_as_owner(
        router,
        LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: room.into(),
            agent_id: agent.into(),
        }),
    )
    .await;
}

async fn dispatch_as_owner(router: &CommandRouter, request: LocalDaemonRequest) {
    let source = KernelCommandSource::DaemonBackground;
    let caller = KernelCaller {
        user_id: Some(OWNER.into()),
        ..KernelCaller::for_source(&source)
    };
    let command = KernelCommand::from_local_request_with_caller(
        "created-peer-test",
        source,
        caller,
        None,
        None,
        &request,
    );
    router
        .dispatch(command, request)
        .await
        .expect("the owner's request is accepted");
}

/// What `kernel` runs after a creator ended or the kernel started: release stale links.
async fn finish_releases(router: &CommandRouter) {
    router.finish_created_peers().await;
}

async fn aliases(kernel: &Kernel, room: &str) -> Vec<String> {
    kernel
        .app
        .lock()
        .await
        .agents()
        .get_session_agents(room)
        .into_iter()
        .filter_map(|agent| agent.alias().map(str::to_owned))
        .collect()
}

async fn deleted_on_record(kernel: &Kernel, agent_id: &str) -> bool {
    kernel
        .app
        .lock()
        .await
        .durable_state_store()
        .agent_deletion_recorded(agent_id)
        .unwrap()
}

#[test]
fn a_peer_in_another_room_of_this_kernel_stays_alive_when_its_creator_ends() {
    run_peer_test("created-peer-local", || async {
        let a = kernel("created-peer-local-a", AgentPermissionLevel::Yolo, true);
        let other = {
            let mut app = a.app.lock().await;
            let other = create_room(&mut app, "other-room", Some(OWNER));
            owned_agent(
                &mut app,
                &other,
                "bystander",
                OWNER,
                AgentPermissionLevel::Yolo,
            );
            other
        };
        let spawned = a
            .command(format!("agent spawn reviewer --room {other}"))
            .await
            .expect("a peer spawns in the other room");
        let peer = a
            .app
            .lock()
            .await
            .agents()
            .get_session_agents(&other)
            .into_iter()
            .find(|agent| agent.alias() == Some("reviewer"))
            .unwrap_or_else(|| panic!("the peer exists: {spawned}"));

        delete_agent(&a.router, &a.room, a.agent.id()).await;
        finish_releases(&a.router).await;

        assert!(
            aliases(&a, &other).await.contains(&"reviewer".to_string()),
            "the peer in another room must stay alive when its creator is deleted"
        );
        assert!(
            !deleted_on_record(&a, peer.id()).await,
            "the peer in another room must not be recorded as deleted"
        );
        assert!(
            aliases(&a, &other).await.contains(&"bystander".to_string()),
            "other agents in the other room stay"
        );
        assert_eq!(
            links(&a).await,
            0,
            "the creator's link is released when the creator ends"
        );
    });
}

#[test]
fn a_peer_on_another_kernel_stays_alive_when_its_creator_ends() {
    run_peer_test("created-peer-remote", || async {
        let (a, b) = two_kernels(
            "created-peer-remote",
            AgentPermissionLevel::Required,
            AgentPermissionLevel::Yolo,
        );
        let spawned = a
            .command(format!(
                "agent spawn reviewer --room {} --kernel {} --no-follow",
                b.room, b.name
            ))
            .await
            .expect("a peer spawns on the other kernel");
        let peer_id = spawned["response"]["spawned"]["agent"]
            .as_str()
            .unwrap()
            .to_string();
        a.send(serde_json::json!({"agent": "worker", "room": b.room, "kernel": b.name, "message": "hello"}))
            .await
            .expect("a message to an existing peer");

        delete_agent(&a.router, &a.room, a.agent.id()).await;
        finish_releases(&a.router).await;

        assert!(
            aliases(&b, &b.room).await.contains(&"reviewer".to_string()),
            "the peer on another kernel must stay alive when its creator is deleted"
        );
        assert!(
            !deleted_on_record(&b, &peer_id).await,
            "the peer on B must not be deleted when its creator on A ends"
        );
        assert!(
            aliases(&b, &b.room).await.contains(&"worker".to_string()),
            "the agent the creator only messaged stays"
        );
        assert_eq!(
            links(&a).await,
            0,
            "the creator's link is released without deleting the peer on B"
        );
        unlink(&[&a, &b]);
    });
}

#[test]
fn a_peer_on_an_offline_kernel_stays_alive_and_link_releases_across_restart() {
    run_peer_test("created-peer-restart", || async {
        let (a, b) = two_kernels(
            "created-peer-restart",
            AgentPermissionLevel::Required,
            AgentPermissionLevel::Yolo,
        );
        a.command(format!(
            "agent spawn reviewer --room {} --kernel {} --no-follow",
            b.room, b.name
        ))
        .await
        .expect("a peer spawns on the other kernel");

        // B is offline when the creator ends: no remote delete is needed, the link releases,
        // and B's peer stays alive after A restarts and B reconnects.
        link_stopped(&b);
        delete_agent(&a.router, &a.room, a.agent.id()).await;
        finish_releases(&a.router).await;
        assert_eq!(links(&a).await, 0, "link releases even while B is offline");
        assert!(aliases(&b, &b.room).await.contains(&"reviewer".to_string()));

        let a = restarted(a).await;
        link(&b);
        finish_releases(&a.router).await;
        assert!(
            aliases(&b, &b.room).await.contains(&"reviewer".to_string()),
            "the peer on B must still be alive after restart and reconnect"
        );
        assert_eq!(links(&a).await, 0);
        unlink(&[&a, &b]);
    });
}

#[test]
fn a_restart_of_the_creators_kernel_keeps_the_peers_of_a_creator_that_is_still_there() {
    run_peer_test("created-peer-live-restart", || async {
        let (a, b) = two_kernels(
            "created-peer-live-restart",
            AgentPermissionLevel::Required,
            AgentPermissionLevel::Yolo,
        );
        a.command(format!(
            "agent spawn reviewer --room {} --kernel {} --no-follow",
            b.room, b.name
        ))
        .await
        .expect("a peer spawns on the other kernel");

        let a = restarted(a).await;
        finish_releases(&a.router).await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            aliases(&b, &b.room).await.contains(&"reviewer".to_string()),
            "the creator is still there, so is its peer"
        );
        assert_eq!(links(&a).await, 1, "live creator keeps its link");
        unlink(&[&a, &b]);
    });
}

/// `kernel` acts on every request, but its answer to a spawn is lost on the way back.
fn link_dropping_after_the_spawn(kernel: &Kernel) {
    link_losing_the_answer(kernel, "target_disconnected");
}

/// `kernel` acts on every request, but a spawn or a message gets `code` in place of its answer.
fn link_losing_the_answer(kernel: &Kernel, code: &'static str) {
    let router = kernel.router.clone();
    peer_agent_link_for_tests::register(
        &kernel.id,
        &kernel.name,
        Arc::new(
            move |from: String, owner: String, request: RelayPeerRequest| {
                let router = router.clone();
                Box::pin(async move {
                    let loses = matches!(
                        request,
                        RelayPeerRequest::SpawnRoomPeer { .. }
                            | RelayPeerRequest::PeerAgentMessage { .. }
                    );
                    let answer = router.relay_peer_agent(&from, &owner, request).await;
                    if loses {
                        return Err(relay_error(code));
                    }
                    answer
                })
            },
        ),
    );
}

#[test]
fn a_peer_survives_room_close_and_active_creator_room_deletion_even_after_lost_spawn_answer() {
    run_peer_test("created-peer-room-end", || async {
        let (a, b) = two_kernels(
            "created-peer-room-end",
            AgentPermissionLevel::Required,
            AgentPermissionLevel::Yolo,
        );
        // B creates the peer, then drops off before the answer reaches the creator.
        link_dropping_after_the_spawn(&b);
        let lost = a
            .command(format!(
                "agent spawn reviewer --room {} --kernel {} --no-follow",
                b.room, b.name
            ))
            .await
            .unwrap_err();
        assert!(lost.contains("uncertain"), "{lost}");
        assert!(aliases(&b, &b.room).await.contains(&"reviewer".to_string()));

        // Closing/archiving the creator's Room keeps the remote peer alive and keeps its link dormant.
        dispatch_as_owner(
            &a.router,
            LocalDaemonRequest::EndSession(EndSessionRequest {
                session_id: a.room.clone(),
            }),
        )
        .await;
        finish_releases(&a.router).await;
        assert!(
            aliases(&b, &b.room).await.contains(&"reviewer".to_string()),
            "closing/archiving the creator Room must not delete the peer in another Room"
        );
        assert_eq!(links(&a).await, 1, "dormant link stays while archived");

        // Bringing the creator Room back and deleting it while active STILL keeps the peer in the
        // other Room alive and releases the link.
        dispatch_as_owner(
            &a.router,
            LocalDaemonRequest::RestoreSession(RestoreSessionRequest {
                session_id: a.room.clone(),
            }),
        )
        .await;
        dispatch_as_owner(
            &a.router,
            LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
                session_ref: a.room.clone(),
                workspace_id: None,
            }),
        )
        .await;
        finish_releases(&a.router).await;

        assert!(
            aliases(&b, &b.room).await.contains(&"reviewer".to_string()),
            "deleting an active creator Room must keep peers in other Rooms alive"
        );
        assert_eq!(
            links(&a).await,
            0,
            "deleting an active creator Room must release its created_peers link"
        );
        unlink(&[&a, &b]);
    });
}

#[test]
fn deleting_an_already_archived_creator_room_keeps_remote_peer_alive_and_releases_link() {
    run_peer_test("created-peer-delete-archived-room", || async {
        let (a, b) = two_kernels(
            "created-peer-delete-archived-room",
            AgentPermissionLevel::Required,
            AgentPermissionLevel::Yolo,
        );
        a.command(format!(
            "agent spawn reviewer --room {} --kernel {} --no-follow",
            b.room, b.name
        ))
        .await
        .expect("a peer spawns on the other kernel");
        assert!(aliases(&b, &b.room).await.contains(&"reviewer".to_string()));

        dispatch_as_owner(
            &a.router,
            LocalDaemonRequest::EndSession(EndSessionRequest {
                session_id: a.room.clone(),
            }),
        )
        .await;
        dispatch_as_owner(
            &a.router,
            LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
                session_ref: a.room.clone(),
                workspace_id: None,
            }),
        )
        .await;
        finish_releases(&a.router).await;

        assert!(
            aliases(&b, &b.room).await.contains(&"reviewer".to_string()),
            "deleting an already closed/archived Room must not delete the remote peer"
        );
        assert_eq!(
            links(&a).await,
            0,
            "the link is released when the archived Room is deleted"
        );
        unlink(&[&a, &b]);
    });
}

/// The other kernel ran the request, but this one never gets the answer: the caller is told so,
/// and the same call again lands once.
fn a_lost_answer_is_uncertain_and_the_same_call_lands_once(test: &'static str, code: &'static str) {
    run_peer_test(test, move || async move {
        let (a, b) = two_kernels(test, AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let spawn = format!(
            "agent spawn reviewer --room {} --kernel {} --no-follow",
            b.room, b.name
        );
        let message = serde_json::json!({
            "agent": "worker",
            "room": b.room,
            "kernel": b.name,
            "message": "parser.rs is mine for the next hour",
            "idempotency_key": "message-1",
        });
        link_losing_the_answer(&b, code);
        for lost in [
            a.command(spawn.clone()).await.unwrap_err(),
            a.send(message.clone()).await.unwrap_err(),
        ] {
            assert!(lost.contains("uncertain"), "{code}: {lost}");
            assert!(lost.contains("make the same call again"), "{code}: {lost}");
        }
        assert_eq!(links(&a).await, 1, "{code}: the peer stays its creator's");

        link(&b);
        a.command(spawn)
            .await
            .expect("the same spawn finds its peer");
        a.send(message)
            .await
            .expect("the same message is taken as sent");
        let reviewers = aliases(&b, &b.room).await;
        let reviewers = reviewers.iter().filter(|alias| *alias == "reviewer");
        assert_eq!(reviewers.count(), 1, "{code}: one peer");
        assert_eq!(b.messages(b.agent.id()).await.len(), 1, "{code}");
        unlink(&[&a, &b]);
    });
}

#[test]
fn an_answer_the_other_kernel_no_longer_keeps_is_uncertain() {
    a_lost_answer_is_uncertain_and_the_same_call_lands_once(
        "peer-answer-dropped",
        "peer_answer_no_longer_kept",
    );
}

#[test]
fn an_answer_lost_with_the_direct_link_is_uncertain() {
    a_lost_answer_is_uncertain_and_the_same_call_lands_once(
        "peer-answer-direct",
        "peer_direct_disconnected",
    );
}

async fn set_room_alias(kernel: &Kernel, alias: &str) {
    let app = kernel.app.lock().await;
    let mut room = app.sessions().get_session(&kernel.room).unwrap();
    room.set_alias(Some(alias.into()));
    app.sessions_mut().restore_session(room);
}

async fn links(kernel: &Kernel) -> usize {
    kernel
        .app
        .lock()
        .await
        .durable_state_store()
        .created_peers()
        .unwrap()
        .len()
}

#[test]
fn a_lost_spawn_answer_keeps_its_link_when_the_retry_finds_the_kernel_offline_and_peer_survives_creator_delete(
) {
    run_peer_test("created-peer-offline-retry", || async {
        let (a, b) = two_kernels(
            "created-peer-offline-retry",
            AgentPermissionLevel::Required,
            AgentPermissionLevel::Yolo,
        );
        let spawn = format!(
            "agent spawn reviewer --room {} --kernel {} --no-follow",
            b.room, b.name
        );
        link_dropping_after_the_spawn(&b);
        let lost = a.command(spawn.clone()).await.unwrap_err();
        assert!(lost.contains("uncertain"), "{lost}");

        // B is down when the same call is made again: that attempt learns nothing about the peer.
        link_stopped(&b);
        a.command(spawn).await.unwrap_err();
        assert_eq!(links(&a).await, 1, "the first attempt's link stays");

        delete_agent(&a.router, &a.room, a.agent.id()).await;
        finish_releases(&a.router).await;
        link(&b);
        finish_releases(&a.router).await;
        assert!(
            aliases(&b, &b.room).await.contains(&"reviewer".to_string()),
            "the peer created by the first attempt stays alive when its creator is deleted"
        );
        assert_eq!(links(&a).await, 0, "the creator's link is released");
        unlink(&[&a, &b]);
    });
}

#[test]
fn a_peer_whose_room_was_renamed_stays_alive_and_releases_link_when_its_creator_ends() {
    run_peer_test("created-peer-renamed-room", || async {
        let (a, b) = two_kernels(
            "created-peer-renamed-room",
            AgentPermissionLevel::Required,
            AgentPermissionLevel::Yolo,
        );
        set_room_alias(&b, "review-room").await;
        link_dropping_after_the_spawn(&b);
        a.command(
            "agent spawn reviewer --room review-room --kernel ".to_string()
                + &b.name
                + " --no-follow",
        )
        .await
        .unwrap_err();
        set_room_alias(&b, "renamed-room").await;

        delete_agent(&a.router, &a.room, a.agent.id()).await;
        finish_releases(&a.router).await;

        assert!(
            aliases(&b, &b.room).await.contains(&"reviewer".to_string()),
            "the peer in the renamed room stays alive when its creator is deleted"
        );
        assert_eq!(links(&a).await, 0, "and its link is released");
        unlink(&[&a, &b]);
    });
}
