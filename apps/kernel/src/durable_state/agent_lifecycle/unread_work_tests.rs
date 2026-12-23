//! Row 1530: a person's cancel notice is not unread work; every other unread row is.
use super::*;
use tests::Fixture;

const ROOM: &str = "room";
const AGENT: &str = "agent";

fn occur(f: &Fixture, kind: &str, id: &str) -> InboxEvent {
    let Outcome::Event(event) = f.apply(Operation::Occur(occurrence(
        ROOM,
        AGENT,
        "source",
        id,
        kind,
        serde_json::json!({"message": id}),
    ))) else {
        panic!("event")
    };
    event
}

#[test]
fn only_a_cancel_notice_is_no_unread_work() {
    let f = Fixture::new();
    assert!(!f.store.agent_has_unread_work(ROOM, AGENT).unwrap());

    // More notices than one inbox page: a message behind them still counts.
    for n in 0..=INBOX_PAGE {
        occur(&f, "work_cancelled", &format!("notice-{n}"));
    }
    assert!(!f.store.agent_has_unread_work(ROOM, AGENT).unwrap());

    let message = occur(&f, "message", "message");
    assert!(f.store.agent_has_unread_work(ROOM, AGENT).unwrap());
    assert!(!f.store.agent_has_unread_work(ROOM, "other").unwrap());

    // Once an inbox read showed it, the agent has it.
    f.apply(Operation::MarkShown {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequences: vec![message.sequence],
        reader: None,
    });
    assert!(!f.store.agent_has_unread_work(ROOM, AGENT).unwrap());
}
