//! Row 1935: after a deletion, and after the first start on an older folder, no file of the
//! folder holds the words. All texts here are made up.
use super::forget::LeftWords;
use super::*;
use crate::test_temp_dir::TestTempDir;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const OWNER: &str = "owner";

fn word(number: usize) -> String {
    format!("Zaunkoenig{number:04}")
}

/// Short texts and ones that need pages of their own.
fn body(number: usize) -> String {
    vec![word(number); [2, 6, 40, 700][number % 4]].join(" ")
}

fn message_id(number: usize) -> String {
    format!("sms-{number:04}")
}

fn thread_id(number: usize) -> String {
    format!("sms-thread-{}", number % 5)
}

fn text(number: usize) -> StoredSmsRecord {
    StoredSmsRecord {
        message_id: message_id(number),
        thread_id: thread_id(number),
        owner_user_id: OWNER.into(),
        peer: format!("+1555000{:04}", number % 5),
        can_reply: true,
        direction: SmsDirection::Inbound,
        state: SmsDeliveryState::Received,
        body: body(number),
        timestamp_ms: 1_700_000_000_000 + number as u64,
        read_at_ms: None,
        sent_by: SmsSenderKind::Peer,
        agent_id: None,
        session_id: None,
        modem_sms_path: Some(format!("/modem/SMS/{number}")),
        error_code: None,
        error_message: None,
    }
}

/// The numbers of the made-up texts whose words stand anywhere in a file below `folder`.
fn texts_in(folder: &Path) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            found.extend(texts_in(&path));
        } else if kind.is_file() {
            let content = std::fs::read(&path).unwrap_or_default();
            found.extend(
                String::from_utf8_lossy(&content)
                    .split("Zaunkoenig")
                    .skip(1)
                    .filter_map(|rest| rest.get(..4)?.parse::<usize>().ok()),
            );
        }
    }
    found
}

fn assert_gone(folder: &Path, numbers: &[usize]) {
    let there = texts_in(folder);
    let left: Vec<_> = numbers.iter().filter(|n| there.contains(n)).collect();
    assert!(left.is_empty(), "words of deleted texts are left: {left:?}");
}

fn assert_whole(store: &DurableKernelStateStore, folder: &Path, numbers: &[usize]) {
    let there = texts_in(folder);
    for number in numbers {
        let kept = store
            .get_sms_message(OWNER, &message_id(*number))
            .unwrap()
            .expect("a text nobody deleted stays");
        assert_eq!(kept.body, body(*number));
        assert_eq!(kept.peer, text(*number).peer);
        assert!(
            there.contains(number),
            "the search finds a text that is there"
        );
    }
}

/// Whether the file was written anew since texts were deleted under an older version.
fn rewritten(folder: &TestTempDir) -> bool {
    Connection::open(folder.path().join("kernel.db"))
        .unwrap()
        .query_row("SELECT file_rewritten FROM sms_words_removed", [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn open(folder: &TestTempDir) -> DurableKernelStateStore {
    DurableKernelStateStore::open_owned(folder.path().join("kernel.db")).unwrap()
}

#[test]
fn row1935_a_deleted_text_leaves_no_words_in_the_folder() {
    let folder = TestTempDir::new("texts-delete");
    let store = open(&folder);
    for number in 0..160 {
        store.record_sms_message(text(number)).unwrap();
        store
            .append_event("test.other", None, serde_json::json!({ "n": number }))
            .unwrap();
    }
    let mut kept: Vec<usize> = (0..160).collect();
    let mut deleted = Vec::new();

    store.delete_sms_message(OWNER, &message_id(159)).unwrap();
    kept.retain(|number| *number != 159);
    deleted.push(159);
    assert_gone(folder.path(), &deleted);

    for number in (0..159).step_by(3) {
        store
            .delete_sms_message(OWNER, &message_id(number))
            .unwrap();
        kept.retain(|kept| *kept != number);
        deleted.push(number);
    }
    store.delete_sms_thread(OWNER, &thread_id(2)).unwrap();
    deleted.extend(kept.iter().filter(|number| *number % 5 == 2));
    kept.retain(|number| number % 5 != 2);

    assert_gone(folder.path(), &deleted);
    assert_whole(&store, folder.path(), &kept);
    let threads = store.list_sms_threads(OWNER, 50, None).unwrap();
    assert_eq!(threads.len(), 4);
    let unread: u32 = threads.iter().map(|thread| thread.unread_count).sum();
    assert_eq!(unread as usize, kept.len());

    drop(store);
    let store = open(&folder);
    assert_gone(folder.path(), &deleted);
    assert_whole(&store, folder.path(), &kept);
    // A new text gets a new place in its thread, never one a deleted text had.
    assert_eq!(store.record_sms_message(text(160)).unwrap().seq, 161);
}

#[test]
fn row1935_a_text_that_came_from_another_account_leaves_no_words_either() {
    let folder = TestTempDir::new("texts-joined");
    let store = open(&folder);
    let numbers: Vec<usize> = (0..60).collect();
    for number in &numbers {
        store.record_sms_message(text(*number)).unwrap();
    }
    let joined = crate::durable_state::owner_enrollment::OwnerEnrollment::new(OWNER, "next");
    store.enroll_owner(joined).unwrap();
    for number in &numbers {
        assert!(store
            .get_sms_message("next", &message_id(*number))
            .unwrap()
            .is_some());
        store
            .delete_sms_message("next", &message_id(*number))
            .unwrap();
    }
    assert_gone(folder.path(), &numbers);
}

/// The folder as the version before the repair left it: whole texts in the event log and in
/// notices, deleted ones only taken out of the list.
fn older_folder(folder: &TestTempDir, deleted: &[usize], count: usize) {
    drop(open(folder));
    let connection = Connection::open(folder.path().join("kernel.db")).unwrap();
    connection
        .execute_batch("PRAGMA secure_delete=OFF; DROP TABLE IF EXISTS sms_words_removed;")
        .unwrap();
    let event = |kind: &str, subject: &str, payload: &serde_json::Value| {
        connection
            .execute(
                "INSERT INTO durable_state_events
                    (event_id, kind, subject_id, timestamp_ms, payload_json)
                 VALUES (lower(hex(randomblob(12))), ?1, ?2, 1, ?3)",
                params![kind, subject, payload.to_string()],
            )
            .unwrap();
    };
    for number in 0..count {
        let text = text(number);
        event(
            RECORD_MESSAGE,
            &text.message_id,
            &serde_json::to_value(&text).unwrap(),
        );
        connection
            .execute(
                "INSERT INTO sms_messages (message_id, thread_id, owner_user_id, peer, direction,
                    state, body, timestamp_ms, sent_by, modem_sms_path)
                 VALUES (?1, ?2, ?3, ?4, 'inbound', 'received', ?5, ?6, 'peer', ?7)",
                params![
                    text.message_id,
                    text.thread_id,
                    OWNER,
                    text.peer,
                    text.body,
                    text.timestamp_ms as i64,
                    text.modem_sms_path
                ],
            )
            .unwrap();
        let preview = preview_snippet(&text.body);
        connection
            .execute(
                "INSERT INTO sms_threads (thread_id, owner_user_id, peer, can_reply,
                    last_message_preview, last_message_direction, last_message_at_ms, unread_count)
                 VALUES (?1, ?2, ?3, 1, ?4, 'inbound', ?5, 1)
                 ON CONFLICT(thread_id) DO UPDATE SET unread_count = unread_count + 1,
                    last_message_preview = excluded.last_message_preview,
                    last_message_at_ms = excluded.last_message_at_ms",
                params![
                    text.thread_id,
                    OWNER,
                    text.peer,
                    preview,
                    text.timestamp_ms as i64
                ],
            )
            .unwrap();
        let card = format!("sms:{OWNER}:{}", text.thread_id);
        event(
            "person_inbox.notice_replaced",
            &card,
            &serde_json::json!({ "card_id": card, "owner_user_id": OWNER, "session_id": "",
                "agent_id": format!("sms:{}", text.thread_id), "title": "Message", "body": preview,
                "link": null, "priority": "high", "created_at_ms": 1, "read": false, "folded": 0 }),
        );
        connection
            .execute(
                "INSERT OR REPLACE INTO person_inbox_notices (card_id, owner_user_id, session_id,
                    agent_id, title, body, priority, created_at_ms, read, folded)
                 VALUES (?1, ?2, '', ?3, 'Message', ?4, 'high', 1, 0, 0)",
                params![card, OWNER, format!("sms:{}", text.thread_id), preview],
            )
            .unwrap();
    }
    for number in deleted {
        event(
            DELETE_MESSAGE,
            &message_id(*number),
            &serde_json::json!({ "owner_user_id": OWNER, "message_id": message_id(*number) }),
        );
        connection
            .execute(
                "DELETE FROM sms_messages WHERE message_id = ?1",
                [message_id(*number)],
            )
            .unwrap();
    }
    // Every deleted text's thread was read anew, as after a real deletion.
    connection
        .execute("UPDATE sms_threads SET last_message_preview = 'later'", [])
        .unwrap();
}

#[test]
fn row1935_the_first_start_removes_the_words_of_texts_deleted_before() {
    let folder = TestTempDir::new("texts-older-folder");
    let deleted: Vec<usize> = (0..120).filter(|number| number % 4 != 1).collect();
    let mut kept: Vec<usize> = (0..120).filter(|number| number % 4 == 1).collect();
    older_folder(&folder, &deleted, 120);
    let there = texts_in(folder.path());
    assert!(
        deleted.iter().all(|number| there.contains(number)),
        "the older folder still holds the words"
    );

    let store = open(&folder);
    assert!(
        !rewritten(&folder),
        "the start does not wait for a new file"
    );
    let events = store.load_events_after(0).unwrap();
    let texts: Vec<_> = events
        .iter()
        .filter(|event| event.kind == RECORD_MESSAGE)
        .collect();
    assert_eq!(texts.len(), 120, "the log keeps every event");
    assert!(events
        .iter()
        .all(|event| !event.payload.to_string().contains("Zaunkoenig")));
    assert_eq!(
        store.finish_removing_left_words(true).unwrap(),
        LeftWords::Gone
    );
    assert!(rewritten(&folder));
    assert_gone(folder.path(), &deleted);
    assert_whole(&store, folder.path(), &kept);
    // An open notice still shows its newest unread text.
    let notices = store.person_inbox_state(OWNER, 2).unwrap().notices;
    assert_eq!(notices.len(), 5);
    for notice in notices {
        let newest = kept
            .iter()
            .rfind(|number| notice.agent_id == format!("sms:{}", thread_id(**number)))
            .unwrap();
        assert_eq!(notice.body, Some(preview_snippet(&body(*newest))));
    }

    let last = kept.pop().unwrap();
    store.delete_sms_message(OWNER, &message_id(last)).unwrap();
    assert_gone(folder.path(), &[last]);
    drop(store);
    assert_whole(&open(&folder), folder.path(), &kept);
}

#[test]
fn row1935_the_new_file_waits_while_another_write_waits() {
    let folder = TestTempDir::new("texts-give-way");
    let deleted: Vec<usize> = (0..60).filter(|number| number % 2 == 0).collect();
    let kept: Vec<usize> = (0..60).filter(|number| number % 2 == 1).collect();
    older_folder(&folder, &deleted, 60);
    let store = open(&folder);
    let there = texts_in(folder.path());
    assert!(deleted.iter().any(|number| there.contains(number)));

    // As the queue looks while a write stands in it.
    let queued = &store.writer.health.enqueued;
    queued.fetch_add(1, Ordering::AcqRel);
    assert_eq!(
        store.finish_removing_left_words(true).unwrap(),
        LeftWords::GaveWay
    );
    assert!(!rewritten(&folder));
    assert_whole(&store, folder.path(), &kept);
    store.record_sms_message(text(61)).unwrap();

    // After enough tries that gave way, one goes through.
    assert_eq!(
        store.finish_removing_left_words(false).unwrap(),
        LeftWords::Gone
    );
    queued.fetch_sub(1, Ordering::AcqRel);
    assert_gone(folder.path(), &deleted);
    assert_whole(&store, folder.path(), &kept);
    assert_whole(&store, folder.path(), &[61]);
}

#[test]
fn row1935_a_removal_that_was_cut_short_goes_on_at_the_next_start() {
    let folder = TestTempDir::new("texts-cut-short");
    let store = open(&folder);
    store.record_sms_message(text(1)).unwrap();
    drop(store);
    let connection = Connection::open(folder.path().join("kernel.db")).unwrap();
    connection
        .execute_batch(&format!(
            "PRAGMA secure_delete=OFF;
             CREATE TABLE left_over (words TEXT);
             INSERT INTO left_over VALUES ('{}');
             DROP TABLE left_over;
             UPDATE sms_words_removed SET file_rewritten = 0;",
            body(3)
        ))
        .unwrap();
    drop(connection);
    assert!(texts_in(folder.path()).contains(&3));
    let store = open(&folder);
    assert_eq!(
        store.finish_removing_left_words(true).unwrap(),
        LeftWords::Gone
    );
    assert_gone(folder.path(), &[3]);
    assert_whole(&store, folder.path(), &[1]);
}

#[test]
fn row1935_a_reader_only_delays_the_removal() {
    let folder = TestTempDir::new("texts-reader");
    let store = open(&folder);
    store.record_sms_message(text(3)).unwrap();
    store.record_sms_message(text(5)).unwrap();
    let reader = Connection::open(folder.path().join("kernel.db")).unwrap();
    reader
        .execute_batch("BEGIN; SELECT count(*) FROM sms_messages;")
        .unwrap();
    store.delete_sms_message(OWNER, &message_id(3)).unwrap();
    assert!(texts_in(folder.path()).contains(&3));
    reader.execute_batch("COMMIT;").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while texts_in(folder.path()).contains(&3) {
        assert!(Instant::now() < deadline, "the words stay in the folder");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_whole(&store, folder.path(), &[5]);
}
