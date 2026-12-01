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


/// Review 1869: the kernel that created a peer moves the spawn's subscription to another agent
/// with a plain follow at a newer generation. That agent's answer is not owed to it.
#[test]
fn a_spawns_subscription_moved_to_another_agent_carries_no_answer_of_that_agent() {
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
        assert_eq!(to_a[0].public_answer, None, "{:?}", to_a[0]);
        unlink(&[&b]);
    });
}
