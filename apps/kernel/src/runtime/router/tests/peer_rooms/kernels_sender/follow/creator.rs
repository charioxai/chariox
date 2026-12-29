// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A peer created on another kernel, as its creator hears it: the creator's follows of that peer
//! share one receipt with the answer, whatever else the creator holds and however the spawn's
//! answer comes back.
use super::*;

/// The agent spawned as `alias` in `b`'s room.
async fn spawned_as(b: &Kernel, alias: &str) -> String {
    let agents = b.app.lock().await.agents().get_session_agents(&b.room);
    let named: Vec<_> = agents
        .into_iter()
        .filter(|agent| agent.alias() == Some(alias))
        .map(|agent| agent.id().to_string())
        .collect();
    assert_eq!(named.len(), 1, "{named:?}");
    named[0].clone()
}

/// Review 1869: a follow whose stored row reads as JSON but not as a follow belongs to another
/// task of the recipient. The healthy follow still hears the peer's end in the same settlement.
#[test]
fn a_corrupt_follow_of_another_task_does_not_hold_back_a_healthy_follows_end() {
    run_peer_test("peer-follow-corrupt-neighbour", || async {
        let (mut a, b, task, _) = followed("peer-follow-corrupt-neighbour").await;
        a.end_turn(false).await;
        (a.token, a.prompt) = running_turn(&mut *a.app.lock().await, &a.room, a.agent.id());
        let other = with_task(&a).await;
        let path = a.app.lock().await.durable_state_store().path().to_owned();
        rusqlite::Connection::open(path)
            .unwrap()
            .execute(
                "INSERT INTO agent_registrations VALUES('follow-corrupt',?1,?2)",
                rusqlite::params![
                    other,
                    serde_json::json!({"id": "follow-corrupt", "task_id": other, "source_id": format!("{}/{}/elsewhere", b.id, b.room), "obligation_id": null, "source_cursor": "not a cursor", "live": true, "peer": true}).to_string(),
                ],
            )
            .unwrap();

        b.end_turn(false).await;
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].payload["task_id"], task.as_str(), "{events:?}");
        assert!(b.outbox_drained().await, "A took the outcome");
        unlink(&[&a, &b]);
    });
}

/// `kernel` answers the second spawn only after the spawned peer's turn ended and its outcomes
/// reached the creator.
fn link_ending_the_peer_turn_before_the_second_spawn_answers(kernel: &Kernel) {
    let (app, router, room) = (
        kernel.app.clone(),
        kernel.router.clone(),
        kernel.room.clone(),
    );
    let spawns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    peer_agent_link_for_tests::register(
        &kernel.id,
        &kernel.name,
        Arc::new(
            move |from: String, owner: String, request: RelayPeerRequest| {
                let (app, router, room) = (app.clone(), router.clone(), room.clone());
                let spawns = spawns.clone();
                Box::pin(async move {
                    let spawn = matches!(request, RelayPeerRequest::SpawnRoomPeer { .. });
                    let answer = router.relay_peer_agent(&from, &owner, request).await;
                    let second =
                        spawn && spawns.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1;
                    if let (true, Ok(RelayPeerResponse::RoomPeerSpawned { agent, .. })) =
                        (second, &answer)
                    {
                        end_turn_with_answer(&app, &router, &room, &agent.agent_id, SHORT_ANSWER)
                            .await;
                        router.runtime_state.deliver_peer_agent_outcomes().await;
                    }
                    answer
                })
            },
        ),
    );
}

/// Review 1869: the creator also follows its peer, and repeats the spawn in the same turn. The
/// peer's turn ends while the repeat is on its way: the spawn's follow still names the peer, so
/// the creator hears the end once, with the answer, and the repeat answers the same peer.
#[test]
fn a_peer_end_while_a_repeated_spawn_is_on_its_way_reaches_its_creator_with_the_answer() {
    run_peer_test("peer-follow-creator-repeat", || async {
        let (a, b) = two_kernels(
            "peer-follow-creator-repeat",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        link_ending_the_peer_turn_before_the_second_spawn_answers(&b);
        let task = with_task(&a).await;
        let spawn = format!(
            "agent spawn installer --room {} --kernel {}",
            b.room, b.name
        );
        let first = a.command(spawn.clone()).await.expect("the spawn answers");
        let peer = first["response"]["spawned"]["agent"]
            .as_str()
            .unwrap_or_else(|| panic!("{first}"))
            .to_owned();
        a.subscribe(
            &task,
            serde_json::json!({"source_id": peer, "room": b.room, "kernel": b.name}),
        )
        .await
        .expect("the creator also follows its peer");

        let repeated = a.command(spawn).await.expect("the repeat answers");
        assert_eq!(repeated["response"]["spawned"]["agent"], peer.as_str());
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(carries_the_answer(&events[0]), "{:?}", events[0]);
        assert!(b.outbox_drained().await, "A took both deliveries");
        unlink(&[&a, &b]);
    });
}

/// Review 1869: the first spawn's answer is lost, the creator follows the peer it made, and the
/// peer's turn ends before the spawn is retried. The retry enrolls the spawn's follow and the
/// creator's one receipt of that end gains the answer.
#[test]
fn a_peer_end_heard_before_a_lost_spawn_answer_is_retried_gives_its_creator_one_receipt_with_the_answer(
) {
    run_peer_test("peer-follow-creator-lost-spawn", || async {
        let (a, b) = two_kernels(
            "peer-follow-creator-lost-spawn",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let created = super::offline::link_losing_the_first_spawn_answer(&b);
        let task = with_task(&a).await;
        let spawn = format!(
            "agent spawn installer --room {} --kernel {}",
            b.room, b.name
        );
        let uncertain = a.command(spawn.clone()).await.unwrap_err();
        assert!(uncertain.contains("uncertain"), "{uncertain}");
        let peer = created.lock().unwrap().clone().expect("B created the peer");
        a.subscribe(
            &task,
            serde_json::json!({"source_id": peer, "room": b.room, "kernel": b.name}),
        )
        .await
        .expect("the creator follows the peer it made");
        end_peer_turn_with_answer(&b, &peer).await;
        assert_eq!(a.peer_events_after_delivery(1).await.len(), 1);
        assert!(b.outbox_drained().await, "A took both deliveries");

        let retried = a
            .command(spawn)
            .await
            .expect("the retry enrolls the spawn's follow");
        assert_eq!(retried["response"]["spawned"]["agent"], peer.as_str());
        let events = a.peer_events().await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(carries_the_answer(&events[0]), "{:?}", events[0]);
        unlink(&[&a, &b]);
    });
}

/// Review 1869: the kernel that created a peer moves the spawn's subscription to another agent
/// with a plain follow at a newer generation. The new follow carries that agent's excerpt.
#[test]
fn a_moved_subscription_carries_the_new_agents_excerpt() {
    run_peer_test("peer-follow-creator-moved", || async {
        let (a, b) = two_kernels(
            "peer-follow-creator-moved",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        with_task(&a).await;
        let spawned = a
            .command(format!(
                "agent spawn installer --room {} --kernel {}",
                b.room, b.name
            ))
            .await
            .expect("a followed peer spawns on the other kernel");
        let subscription = spawned["follow_registration_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_owned();
        a.command(format!(
            "agent spawn tester --room {} --kernel {} --no-follow",
            b.room, b.name
        ))
        .await
        .expect("a second peer spawns");
        let other = spawned_as(&b, "tester").await;
        unlink(&[&a]);

        let mut moved = subscribe_request(&subscription, 2, &b.room);
        if let RelayPeerRequest::SubscribePeerAgent { target, .. } = &mut moved {
            target.agent = other.clone();
        }
        let subscribed = b.peer_request(&a.id, moved).await;
        assert!(
            matches!(
                subscribed,
                RelayPeerResponse::PeerAgentSubscribed { generation: 2, .. }
            ),
            "{subscribed:?}"
        );
        end_peer_turn_with_answer(&b, &other).await;
        let owed = b.outbox().await;
        let to_a: Vec<_> = owed
            .iter()
            .filter(|row| row.subscription_id == subscription)
            .collect();
        assert_eq!(to_a.len(), 1, "{owed:?}");
        assert_eq!(to_a[0].target_agent, other);
        assert_eq!(
            to_a[0].public_answer.as_ref().unwrap()["excerpt"],
            SHORT_ANSWER
        );
        unlink(&[&b]);
    });
}

/// `kernel` takes each follow as asked and tells the follower once it holds it, but answers it
/// only when `answer` opens.
fn link_holding_the_follow_answer(
    kernel: &Kernel,
    held: Arc<tokio::sync::Notify>,
    answer: Arc<tokio::sync::Notify>,
) {
    let router = kernel.router.clone();
    peer_agent_link_for_tests::register(
        &kernel.id,
        &kernel.name,
        Arc::new(
            move |from: String, owner: String, request: RelayPeerRequest| {
                let router = router.clone();
                let (held, answer) = (held.clone(), answer.clone());
                Box::pin(async move {
                    let follow = matches!(request, RelayPeerRequest::SubscribePeerAgent { .. });
                    let reply = router.relay_peer_agent(&from, &owner, request).await;
                    if follow {
                        held.notify_one();
                        answer.notified().await;
                    }
                    reply
                })
            },
        ),
    );
}

/// Review 1869: the creator also follows its peer, and that follow's answer is on its way when
/// the peer's turn ends and the creator ends the spawn's follow. The answered receipt stays as
/// it is: the plain follow enrolls and joins it, keeping the answer.
#[test]
fn a_plain_follow_answered_after_the_spawns_follow_ended_keeps_the_creators_answer() {
    run_peer_test("peer-follow-creator-late-follow", || async {
        let (a, b) = two_kernels(
            "peer-follow-creator-late-follow",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let task = with_task(&a).await;
        let spawned = a
            .command(format!(
                "agent spawn installer --room {} --kernel {}",
                b.room, b.name
            ))
            .await
            .expect("a followed peer spawns on the other kernel");
        let spawn_follow = spawned["follow_registration_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_owned();
        let peer = spawned["response"]["spawned"]["agent"]
            .as_str()
            .unwrap()
            .to_owned();
        let (held, answer) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        link_holding_the_follow_answer(&b, held.clone(), answer.clone());

        let (followed, ()) = tokio::join!(
            a.subscribe(
                &task,
                serde_json::json!({"source_id": peer, "room": b.room, "kernel": b.name}),
            ),
            async {
                held.notified().await;
                end_peer_turn_with_answer(&b, &peer).await;
                let events = a.peer_events_after_delivery(1).await;
                assert_eq!(events.len(), 1, "{events:?}");
                assert!(carries_the_answer(&events[0]), "{:?}", events[0]);
                a.tool(
                    "chariox.events.unsubscribe",
                    &task,
                    serde_json::json!({"registration_id": spawn_follow}),
                )
                .await
                .expect("the creator ends the spawn's follow");
                answer.notify_one();
            }
        );
        let followed = followed.expect("the plain follow enrolls");
        let events = a.peer_events().await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(carries_the_answer(&events[0]), "{:?}", events[0]);
        let id = followed["registration_id"].as_str().unwrap();
        let held = a
            .app
            .lock()
            .await
            .durable_state_store()
            .agent_registration(id)
            .unwrap()
            .unwrap();
        assert!(held.live, "the plain follow holds: {held:?}");
        assert!(b.outbox_drained().await, "A took both deliveries");
        unlink(&[&a, &b]);
    });
}
