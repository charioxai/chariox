//! A peer created on another kernel, as its creator hears it: the creator's follows of that peer
//! share one receipt with the answer, whatever else the creator holds and however the spawn's
//! answer comes back.
use super::*;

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

