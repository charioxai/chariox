// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[test]
fn retry_cannot_change_words_pin_policy_or_receiver_even_after_a_lost_receipt() {
    let mut db = rusqlite::Connection::open_in_memory().unwrap();
    let mut start = Start {
        request_id: "id".into(),
        room: "room".into(),
        agent: "agent".into(),
        words: "words".into(),
        locked: true,
        requires_phone_pin: true,
    };
    let who = Binding::new("person", "phone", "desk");
    let reserve =
        |db: &mut rusqlite::Connection, start: &Start| store::reserve(db, &who, start, "root");
    assert!(reserve(&mut db, &start).unwrap().fresh);
    let retry = reserve(&mut db, &start).unwrap();
    assert!(!retry.fresh && !retry.accepted);
    store::accepted(&db, "root").unwrap();
    let retry = reserve(&mut db, &start).unwrap();
    assert!(retry.accepted && !retry.fresh);
    assert_eq!(retry.root, "root");
    start.words.push('!');
    assert!(reserve(&mut db, &start).is_err());
    start.words.pop();
    start.requires_phone_pin = false;
    assert!(reserve(&mut db, &start).is_err());
    start.requires_phone_pin = true;
    start.agent.push('2');
    assert!(reserve(&mut db, &start).is_err());
}

#[test]
fn child_and_grandchild_keep_the_origin_and_cannot_merge_two_guarded_turns() {
    let mut db = rusqlite::Connection::open_in_memory().unwrap();
    let who = Binding::new("person", "phone", "desk");
    for id in ["one", "two"] {
        let start = Start {
            request_id: id.into(),
            room: "room".into(),
            agent: "agent".into(),
            words: "words".into(),
            locked: true,
            requires_phone_pin: true,
        };
        store::reserve(&mut db, &who, &start, id).unwrap();
    }
    store::inherit(&mut db, &["one"], &["child"]).unwrap();
    store::inherit(&mut db, &["child"], &["work", "active"]).unwrap();
    assert_eq!(store::guard(&db, "active").unwrap().as_deref(), Some("one"));
    assert!(store::inherit(&mut db, &["two"], &["work"]).is_err());
    assert!(store::inherit(&mut db, &["one", "two"], &["batch"]).is_err());
    assert_eq!(store::guard(&db, "work").unwrap().as_deref(), Some("one"));
    db.execute_batch("PRAGMA query_only=ON").unwrap();
    assert!(store::inherit(&mut db, &["one"], &["another"]).is_err());
}

#[tokio::test]
async fn read_retries_keep_sequence_and_stop_revokes_a_pending_child_question() {
    let live = Arc::new(Live::new(Binding::new("person", "phone", "desk")));
    live.push("First".into());
    live.push("Second".into());
    assert_eq!(live.read(0).await.unwrap().pieces.len(), 2);
    assert_eq!(
        live.read(1).await.unwrap().pieces,
        vec![(2, "Second".to_string())]
    );
    let mut child = Box::pin(live.ask("child"));
    assert!(tokio::time::timeout(Duration::from_millis(10), &mut child)
        .await
        .is_err());
    let question = live.read(2).await.unwrap().question.unwrap();
    assert_eq!(question.prompt, "child");
    live.close();
    assert!(!live.finish(&question, true));
    assert!(!child.await);
}
