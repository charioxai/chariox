//! Row 1012: the machine's shell shows the owner's Inbox. A real kernel and a real agent tool
//! call on one side, a stand-in for the shell's notification service on a private session bus
//! on the other.
use super::person_inbox_notify::{room, Room};
use crate::device::test_bus::PrivateBus;
use crate::device::test_shell::{stop, ShellWorld};
use crate::device::{DeviceServices, DeviceWaits};
use crate::local::InboxCardChange;
use crate::test_support::TestTempDir;

/// A machine with a session bus, and the kernel of `room` showing its Inbox on it.
struct Phone {
    _temp: TestTempDir,
    bus: PrivateBus,
    services: DeviceServices,
    room: Room,
}

fn phone_with(label: &str, shorten: fn(&mut DeviceWaits)) -> Phone {
    let temp = TestTempDir::new(label);
    let bus = PrivateBus::start(temp.path(), "session");
    let mut environment = bus.environment(temp.path());
    shorten(&mut environment.waits);
    Phone {
        services: DeviceServices::new(environment),
        room: room(label),
        _temp: temp,
        bus,
    }
}

fn phone(label: &str) -> Phone {
    phone_with(label, |_| {})
}

impl Phone {
    /// Starts the kernel's shell task as the kernel does at its own start.
    async fn start_showing(&self) -> tokio::task::JoinHandle<()> {
        let shell = self.services.shell().await.unwrap();
        let state = self.room.router.runtime_state.clone();
        let view = state.inbox_on_shell(shell).await;
        tokio::spawn(async move { state.keep_showing(view).await })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_notice_an_agent_sends_is_shown_by_the_shell_and_leaves_it_when_read() {
    let phone = phone("shell-notice");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;

    let card_id = phone
        .room
        .notify(serde_json::json!({
            "title": "PR #976 is ready",
            "body": "Review <main> & merge",
            "priority": "high",
        }))
        .await
        .unwrap();

    let sent = world.sent(1).await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].app_name, "Chariox");
    assert_eq!(sent[0].replaces_id, 0);
    assert_eq!(sent[0].summary, "PR #976 is ready");
    assert_eq!(sent[0].body, "Review &lt;main&gt; &amp; merge");
    assert_eq!(sent[0].urgency, Some(1));
    assert_eq!(world.screen_wakes(1).await, 1);
    assert_eq!(world.feedback(1).await[0].event, "message-new-instant");

    phone
        .room
        .set(&[&card_id], InboxCardChange::Read { read: true })
        .await
        .unwrap();

    assert_eq!(world.closed(1).await, vec![sent[0].id]);
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kernel_that_starts_under_a_running_shell_shows_only_what_arrives_after() {
    let phone = phone("shell-baseline");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    phone
        .room
        .notify(serde_json::json!({"title": "Sent before the restart", "priority": "high"}))
        .await
        .unwrap();

    let task = phone.start_showing().await;
    phone
        .room
        .notify(serde_json::json!({"title": "Sent after the restart", "priority": "high"}))
        .await
        .unwrap();

    let sent = world.sent(1).await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let summaries: Vec<_> = world
        .get()
        .sent
        .iter()
        .map(|sent| sent.summary.clone())
        .collect();
    assert_eq!(summaries, ["Sent after the restart"], "{sent:?}");
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_that_starts_later_is_shown_everything_that_waits() {
    let phone = phone("shell-late");
    let task = phone.start_showing().await;
    for title in ["First", "Second"] {
        phone
            .room
            .notify(serde_json::json!({ "title": title, "priority": "high" }))
            .await
            .unwrap();
    }

    let world = ShellWorld::phosh();
    let service = world.serve(&phone.bus).await;
    let mut summaries: Vec<_> = world
        .sent(2)
        .await
        .into_iter()
        .map(|sent| sent.summary)
        .collect();
    summaries.sort();
    assert_eq!(summaries, ["First", "Second"]);

    // The shell restarts: what it showed is gone, and the cards still wait.
    stop(service).await;
    let restarted = ShellWorld::phosh();
    let _service = restarted.serve(&phone.bus).await;
    assert_eq!(restarted.sent(2).await.len(), 2);
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_that_never_answers_holds_no_notice_back() {
    let phone = phone_with("shell-stuck", |waits| {
        waits.shell_notify = std::time::Duration::from_millis(300);
    });
    let world = ShellWorld::phosh();
    world.get().hangs = true;
    let _service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;

    let asked = std::time::Instant::now();
    let card_id = phone
        .room
        .notify(serde_json::json!({"title": "Stored whatever the shell does", "priority": "high"}))
        .await
        .unwrap();

    assert!(
        asked.elapsed() < std::time::Duration::from_secs(5),
        "notify_person never waits for the shell, took {:?}",
        asked.elapsed()
    );
    assert!(card_id.starts_with("notice_"));
    // The shell answers again, well after the kernel gave up on its one call: the card it never
    // took is not offered again, a new one is shown.
    world.called(1).await;
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    world.get().hangs = false;
    phone
        .room
        .notify(serde_json::json!({"title": "Shown once the shell answers", "priority": "high"}))
        .await
        .unwrap();

    let sent = world.sent(1).await;
    assert_eq!(sent[0].summary, "Shown once the shell answers");
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn do_not_disturb_keeps_new_cards_in_the_inbox_without_interrupting_the_person() {
    use serde_json::json;
    let phone = phone("shell-dnd");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;
    let runtime = &phone.room.router.runtime_state;
    for enabled in [true, false] {
        let command = serde_json::from_value(
            json!({"op":"notifications","action":"set_do_not_disturb","enabled":enabled}),
        )
        .unwrap();
        runtime.device_request(command).await.unwrap();
        let status =
            serde_json::from_value(json!({"op":"notifications","action":"status"})).unwrap();
        let result = runtime.device_request(status).await.unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap()["notifications"]["do_not_disturb"],
            enabled
        );
        let title = if enabled { "Quiet" } else { "Audible" };
        let id = phone
            .room
            .notify(json!({"title": title, "priority": "high"}))
            .await
            .unwrap();
        assert!(phone
            .room
            .inbox()
            .await
            .iter()
            .any(|card| card.card_id == id));
        if enabled {
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
            assert!(world.get().sent.is_empty());
            assert_eq!(
                world.get().screen_wakes,
                0,
                "DND must keep locked screen dark"
            );
            assert!(
                world.get().feedback.is_empty(),
                "DND must suppress sound/vibration"
            );
        }
    }
    let sent = world.sent(1).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].summary, "Audible");
    assert_eq!(world.screen_wakes(1).await, 1);
    assert_eq!(world.feedback(1).await.len(), 1);
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unread_normal_priority_notice_alerts_os_shell_while_read_and_snoozed_stay_quiet() {
    let phone = phone("shell-normal-banner");
    let world = ShellWorld::phosh();
    let service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;

    let normal_id = phone
        .room
        .notify(serde_json::json!({
            "title": "Todo due now",
            "priority": "normal",
        }))
        .await
        .unwrap();
    assert!(phone
        .room
        .inbox()
        .await
        .iter()
        .any(|card| card.card_id == normal_id));

    let sent = world.sent(1).await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].summary, "Todo due now");
    assert_eq!(world.screen_wakes(1).await, 1);
    assert_eq!(world.feedback(1).await.len(), 1);

    // Marking the normal notice read closes its OS shell notification.
    phone
        .room
        .set(&[&normal_id], InboxCardChange::Read { read: true })
        .await
        .unwrap();
    assert_eq!(world.closed(1).await, vec![sent[0].id]);

    // A second normal notice snoozed before a late shell connects stays quiet.
    stop(service).await;
    let snoozed_id = phone
        .room
        .notify(serde_json::json!({
            "title": "Snoozed reminder",
            "priority": "normal",
        }))
        .await
        .unwrap();
    phone
        .room
        .set(
            &[&snoozed_id],
            InboxCardChange::Snooze {
                until_ms: Some(u64::MAX / 2),
            },
        )
        .await
        .unwrap();
    let late_world = ShellWorld::phosh();
    let _late_service = late_world.serve(&phone.bus).await;
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    assert!(
        late_world.get().sent.is_empty(),
        "read and snoozed notices must not interrupt the OS shell"
    );
    assert_eq!(late_world.get().screen_wakes, 0);
    assert!(late_world.get().feedback.is_empty());
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn do_not_disturb_survives_two_quiet_periods_before_shell_start_and_restart() {
    use serde_json::json;
    let phone = phone("dnd-twice");
    let task = phone.start_showing().await;
    let runtime = &phone.room.router.runtime_state;
    let mut ids = Vec::new();
    for (enabled, title) in [
        (true, "First quiet notice"),
        (false, "Between periods"),
        (true, "Second quiet notice"),
        (false, "After both"),
    ] {
        let command = serde_json::from_value(
            json!({"op":"notifications","action":"set_do_not_disturb","enabled":enabled}),
        )
        .unwrap();
        runtime.device_request(command).await.unwrap();
        ids.push(
            phone
                .room
                .notify(json!({"title": title, "priority": "high"}))
                .await
                .unwrap(),
        );
        // Keep the next switch out of this card's millisecond.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    for _ in 0..2 {
        let world = ShellWorld::phosh();
        let service = world.serve(&phone.bus).await;
        world.sent(2).await;
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let mut titles: Vec<_> = world.get().sent.iter().map(|n| n.summary.clone()).collect();
        titles.sort();
        assert_eq!(titles, ["After both", "Between periods"]);
        stop(service).await;
    }
    let cards = phone.room.inbox().await;
    assert!(ids
        .iter()
        .all(|id| cards.iter().any(|card| &card.card_id == id)));
    task.abort();
}

/// Row 1303 under the row 1156 locked-privacy rule: while the device is locked the shell is
/// shown only each card's kind, the words of the lock cards; unlocked, the card's own words.
/// Locking and unlocking replace what the shell shows in place, and no replacement wakes the
/// screen or plays a sound again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_locked_device_shows_the_shell_only_each_cards_kind() {
    use serde_json::json;
    let phone = phone("shell-locked-kind");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;
    let runtime = &phone.room.router.runtime_state;
    let device = |command: serde_json::Value| async move {
        runtime
            .device_request(serde_json::from_value(command).unwrap())
            .await
            .unwrap();
    };
    let words = |sent: &crate::device::test_shell::Sent| format!("{} {}", sent.summary, sent.body);

    // Unlocked: the card's own words.
    phone
        .room
        .notify(json!({"title": "SHELL_PRIVATE_TITLE_A", "body": "SHELL_PRIVATE_BODY_A", "priority": "high"}))
        .await
        .unwrap();
    let sent = world.sent(1).await;
    assert_eq!(
        (sent[0].summary.as_str(), sent[0].body.as_str()),
        ("SHELL_PRIVATE_TITLE_A", "SHELL_PRIVATE_BODY_A")
    );
    let shown_a = sent[0].id;

    // Unlock -> lock: the shown card is replaced in place by its kind.
    device(json!({"op": "lock", "action": "set_pin", "new_pin": "2580"})).await;
    device(json!({"op": "lock", "action": "lock"})).await;
    let sent = world.sent(2).await;
    assert_eq!(sent[1].replaces_id, shown_a);
    assert_eq!(
        (sent[1].summary.as_str(), sent[1].body.as_str()),
        ("Notification", "Unlock to view")
    );

    // Locked: a new card reaches the shell by its kind only.
    phone
        .room
        .notify(json!({"title": "SHELL_PRIVATE_TITLE_B", "body": "SHELL_PRIVATE_BODY_B", "priority": "high"}))
        .await
        .unwrap();
    let sent = world.sent(3).await;
    assert_eq!(sent[2].replaces_id, 0);
    assert_eq!(
        (sent[2].summary.as_str(), sent[2].body.as_str()),
        ("Notification", "Unlock to view")
    );
    for locked in &sent[1..3] {
        assert!(
            !words(locked).contains("SHELL_PRIVATE"),
            "a locked device's shell is shown no card words: {locked:?}"
        );
    }

    // Lock -> unlock: both cards get their own words back in place.
    device(json!({"op": "lock", "action": "unlock", "pin": "2580"})).await;
    let sent = world.sent(5).await;
    let mut restored: Vec<_> = sent[3..5]
        .iter()
        .map(|sent| (sent.replaces_id != 0, words(sent)))
        .collect();
    restored.sort();
    assert_eq!(
        restored,
        [
            (
                true,
                "SHELL_PRIVATE_TITLE_A SHELL_PRIVATE_BODY_A".to_owned()
            ),
            (
                true,
                "SHELL_PRIVATE_TITLE_B SHELL_PRIVATE_BODY_B".to_owned()
            ),
        ]
    );

    // Only the two new cards woke the screen and sounded; no replacement did.
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert_eq!(world.get().sent.len(), 5);
    assert_eq!(world.get().screen_wakes, 2);
    assert_eq!(world.get().feedback.len(), 2);
    task.abort();
}

impl Phone {
    async fn device(&self, command: serde_json::Value) {
        self.room
            .router
            .runtime_state
            .device_request(serde_json::from_value(command).unwrap())
            .await
            .unwrap();
    }

    /// A text from the same sender in the same thread, a moment after the one before. It is
    /// stored (unread) before its notice is raised, as the Messages service does.
    async fn incoming_text(&self, preview: &str) {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        self.room
            .router
            .runtime_state
            .durable_state_store()
            .record_sms_message(crate::durable_state::StoredSmsRecord {
                message_id: format!("sms-{preview}"),
                thread_id: "thread-1".into(),
                owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                peer: "Mom".into(),
                can_reply: true,
                direction: crate::local::SmsDirection::Inbound,
                state: crate::local::SmsDeliveryState::Received,
                body: preview.into(),
                timestamp_ms: crate::session::unix_epoch_ms(),
                read_at_ms: None,
                sent_by: crate::local::SmsSenderKind::Peer,
                agent_id: None,
                session_id: None,
                modem_sms_path: None,
                error_code: None,
                error_message: None,
            })
            .unwrap();
        self.room
            .router
            .runtime_state
            .notify_incoming_sms(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "thread-1",
                &format!("sms-{preview}"),
                "Mom",
            )
            .await
            .unwrap();
    }

    /// The kernel's shell task ends and starts again, as at a kernel restart: only what the
    /// kernel kept on disk carries over.
    async fn restart_showing(
        &self,
        task: tokio::task::JoinHandle<()>,
    ) -> tokio::task::JoinHandle<()> {
        task.abort();
        let _ = task.await;
        self.start_showing().await
    }
}

/// Row 1303: Do Not Disturb holds back alerts, never the words a lock takes off the screen. A
/// card the shell shows in full is replaced by its kind when the device locks with Do Not
/// Disturb on, ending Do Not Disturb while locked sends nothing, and unlocking restores it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locking_with_do_not_disturb_on_still_takes_the_words_off_the_shell() {
    use serde_json::json;
    let phone = phone("shell-dnd-lock");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;
    phone
        .room
        .notify(
            json!({"title": "DND_PRIVATE_TITLE", "body": "DND_PRIVATE_BODY", "priority": "high"}),
        )
        .await
        .unwrap();
    let shown = world.sent(1).await[0].id;
    assert_eq!(world.screen_wakes(1).await, 1);

    phone
        .device(json!({"op":"notifications","action":"set_do_not_disturb","enabled":true}))
        .await;
    phone
        .device(json!({"op": "lock", "action": "set_pin", "new_pin": "2580"}))
        .await;
    phone.device(json!({"op": "lock", "action": "lock"})).await;
    let sent = world.sent(2).await;
    assert_eq!(sent[1].replaces_id, shown);
    assert_eq!(
        (sent[1].summary.as_str(), sent[1].body.as_str()),
        ("Notification", "Unlock to view")
    );

    phone
        .device(json!({"op":"notifications","action":"set_do_not_disturb","enabled":false}))
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert_eq!(
        world.get().sent.len(),
        2,
        "ending Do not disturb while locked sends nothing"
    );

    phone
        .device(json!({"op": "lock", "action": "unlock", "pin": "2580"}))
        .await;
    let sent = world.sent(3).await;
    assert_eq!(sent[2].replaces_id, shown);
    assert_eq!(sent[2].summary, "DND_PRIVATE_TITLE");
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert_eq!(world.get().sent.len(), 3);
    assert_eq!(world.get().screen_wakes, 1);
    assert_eq!(world.get().feedback.len(), 1);
    task.abort();
}

/// Row 1303: a kernel that restarts while the device is locked replaces in place what the one
/// before it showed when the device unlocks: no second notification, no second alert.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_while_locked_then_unlock_replaces_in_place_without_alerting_again() {
    use serde_json::json;
    let phone = phone("shell-restart-locked");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    phone
        .device(json!({"op": "lock", "action": "set_pin", "new_pin": "2580"}))
        .await;
    phone.device(json!({"op": "lock", "action": "lock"})).await;
    let task = phone.start_showing().await;
    phone
        .room
        .notify(json!({"title": "RESTART_PRIVATE_TITLE", "body": "RESTART_PRIVATE_BODY", "priority": "high"}))
        .await
        .unwrap();
    let sent = world.sent(1).await;
    assert_eq!(sent[0].summary, "Notification");
    let shown = sent[0].id;
    assert_eq!(world.screen_wakes(1).await, 1);
    assert_eq!(world.feedback(1).await.len(), 1);

    let task = phone.restart_showing(task).await;
    let sent = world.sent(2).await;
    assert_eq!(sent[1].replaces_id, shown);
    assert_eq!(
        (sent[1].summary.as_str(), sent[1].body.as_str()),
        ("Notification", "Unlock to view")
    );
    phone
        .device(json!({"op": "lock", "action": "unlock", "pin": "2580"}))
        .await;
    let sent = world.sent(3).await;
    assert!(
        sent[1..].iter().all(|later| later.replaces_id == shown),
        "after a restart the kernel only replaces what it showed: {sent:?}"
    );
    let last = sent.last().unwrap();
    assert_eq!(
        (last.summary.as_str(), last.body.as_str()),
        ("RESTART_PRIVATE_TITLE", "RESTART_PRIVATE_BODY")
    );
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert_eq!(world.get().sent.len(), 3);
    assert_eq!(
        world.get().screen_wakes,
        1,
        "unlock after a restart wakes nothing"
    );
    assert_eq!(
        world.get().feedback.len(),
        1,
        "unlock after a restart sounds nothing"
    );
    task.abort();
}

/// Row 1303: a kernel that restarts while the device is unlocked takes the words of what the
/// one before it showed off the shell when the device locks, in place and without alerting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_while_unlocked_then_lock_replaces_the_shown_words_in_place() {
    use serde_json::json;
    let phone = phone("shell-restart-unlocked");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;
    phone
        .room
        .notify(json!({"title": "BEFORE_PRIVATE_TITLE", "body": "BEFORE_PRIVATE_BODY", "priority": "high"}))
        .await
        .unwrap();
    let shown = world.sent(1).await[0].id;
    assert_eq!(world.screen_wakes(1).await, 1);
    assert_eq!(world.feedback(1).await.len(), 1);

    let task = phone.restart_showing(task).await;
    let sent = world.sent(2).await;
    assert_eq!(sent[1].replaces_id, shown);
    assert_eq!(
        (sent[1].summary.as_str(), sent[1].body.as_str()),
        ("BEFORE_PRIVATE_TITLE", "BEFORE_PRIVATE_BODY")
    );
    phone
        .device(json!({"op": "lock", "action": "set_pin", "new_pin": "2580"}))
        .await;
    phone.device(json!({"op": "lock", "action": "lock"})).await;
    let sent = world.sent(3).await;
    assert!(
        sent[1..].iter().all(|later| later.replaces_id == shown),
        "after a restart the kernel only replaces what it showed: {sent:?}"
    );
    let last = sent.last().unwrap();
    assert_eq!(
        (last.summary.as_str(), last.body.as_str()),
        ("Notification", "Unlock to view")
    );
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert_eq!(world.get().sent.len(), 3);
    assert_eq!(world.get().screen_wakes, 1);
    assert_eq!(world.get().feedback.len(), 1);
    task.abort();
}

/// Row 1226: a second text in a thread is a new message. Its one notification is replaced in place
/// and wakes the screen and sounds again; locking, unlocking and a kernel restart alert nothing,
/// and with Do Not Disturb on a new text replaces the notification without an alert.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_text_in_a_thread_alerts_again_on_the_same_notification() {
    use serde_json::json;
    let phone = phone("shell-second-text");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;
    phone.incoming_text("First text").await;
    let shown = world.sent(1).await[0].id;
    assert_eq!(world.screen_wakes(1).await, 1);

    phone.incoming_text("Second text").await;
    let sent = world.sent(2).await;
    assert_eq!(
        sent[1].replaces_id, shown,
        "a second text replaces its thread's notification"
    );
    assert_eq!(
        world.screen_wakes(2).await,
        2,
        "a second text wakes the screen again"
    );
    assert_eq!(
        world.feedback(2).await.len(),
        2,
        "a second text sounds again"
    );

    phone
        .device(json!({"op": "lock", "action": "set_pin", "new_pin": "2580"}))
        .await;
    phone.device(json!({"op": "lock", "action": "lock"})).await;
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    phone
        .device(json!({"op": "lock", "action": "unlock", "pin": "2580"}))
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert_eq!(
        world.get().screen_wakes,
        2,
        "locking and unlocking alert nothing"
    );

    let task = phone.restart_showing(task).await;
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    assert_eq!(world.get().screen_wakes, 2, "a restart alerts nothing");
    assert_eq!(world.get().feedback.len(), 2);

    phone
        .device(json!({"op":"notifications","action":"set_do_not_disturb","enabled":true}))
        .await;
    let before = world.get().sent.len();
    phone.incoming_text("Third text").await;
    let sent = world.sent(before + 1).await;
    assert_eq!(
        sent.last().unwrap().replaces_id,
        shown,
        "a quiet text still replaces in place"
    );
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert_eq!(
        world.get().screen_wakes,
        2,
        "Do not disturb: a new text wakes nothing"
    );
    assert_eq!(
        world.get().feedback.len(),
        2,
        "Do not disturb: a new text sounds nothing"
    );
    assert!(
        world.get().sent[1..]
            .iter()
            .all(|later| later.replaces_id == shown),
        "one thread keeps one notification: {:?}",
        world.get().sent
    );
    task.abort();
}

/// Row 1226: a noisy agent's notices fold into one card. The card alerts once when it appears;
/// every fold after that replaces its notification without waking the screen or sounding, so
/// the rate limit holds on the phone too. A second text in a thread still alerts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_noisy_card_alerts_once_and_its_folds_alert_nothing() {
    use serde_json::json;
    let phone = phone("shell-noisy-folds");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;
    // Five notices from one agent, then the sixth folds into its noisy card.
    for at in 0..6 {
        phone
            .room
            .notify(
                json!({"title": format!("Loop {at}"), "body": "LOOP_PRIVATE", "priority": "high"}),
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    }
    let sent = world.sent(6).await;
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    let alerts = world.get().screen_wakes;
    assert_eq!(
        alerts, 6,
        "five notices and the noisy card each alert once: {sent:?}"
    );
    assert_eq!(world.get().feedback.len(), 6);
    // Cards that arrive together reach the shell in one pass, in any order: find the noisy one.
    let noisy = world
        .get()
        .sent
        .iter()
        .find(|notification| notification.summary.contains("more notifications"))
        .expect("the noisy card is shown")
        .id;

    // More notices fold into the noisy card: replaced in place, never an alert.
    for at in 6..10 {
        phone
            .room
            .notify(
                json!({"title": format!("Loop {at}"), "body": "LOOP_PRIVATE", "priority": "high"}),
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let world_now = world.get().sent.clone();
    assert!(
        world_now[6..]
            .iter()
            .all(|later| later.replaces_id == noisy),
        "folds only replace the noisy card's notification: {world_now:?}"
    );
    assert_eq!(world.get().screen_wakes, alerts, "a fold wakes nothing");
    assert_eq!(world.get().feedback.len(), 6, "a fold sounds nothing");

    // A genuine new arrival still alerts: two texts in a thread.
    phone.incoming_text("First text").await;
    assert_eq!(
        world.screen_wakes(7).await,
        7,
        "a new text wakes the screen"
    );
    phone.incoming_text("Second text").await;
    assert_eq!(
        world.screen_wakes(8).await,
        8,
        "a second text wakes the screen again"
    );
    assert_eq!(world.feedback(8).await.len(), 8);
    task.abort();
}

/// Another app posts a notification on the session bus's notification service, as a real one
/// would; returns its id there.
async fn other_app_notify(bus: &PrivateBus, title: &str) -> u32 {
    let connection = zbus::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .build()
        .await
        .unwrap();
    let hints: std::collections::HashMap<&str, zbus::zvariant::Value<'_>> =
        std::collections::HashMap::new();
    let reply = connection
        .call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &(
                "OtherApp",
                0u32,
                "",
                title,
                "other body",
                Vec::<&str>::new(),
                hints,
                -1i32,
            ),
        )
        .await
        .unwrap();
    reply.body().deserialize::<u32>().unwrap()
}

/// Row 1303: ids a kernel kept belong to the notification service that issued them. When the
/// shell restarted while the kernel was down, a new kernel neither closes another app's
/// notification with a kept id nor replaces it with a card.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kept_ids_of_another_notification_service_close_no_other_apps_notification() {
    use serde_json::json;
    let phone = phone("shell-stale-close");
    let world = ShellWorld::phosh();
    let service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;
    let card = phone
        .room
        .notify(json!({"title": "STALE_T", "priority": "high"}))
        .await
        .unwrap();
    world.sent(1).await;
    task.abort();
    let _ = task.await;
    stop(service).await; // the shell restarts while the kernel is down
    let fresh = ShellWorld::phosh();
    let _service = fresh.serve(&phone.bus).await;
    let other = other_app_notify(&phone.bus, "OTHER_APP").await;
    phone
        .room
        .set(&[&card], InboxCardChange::Read { read: true })
        .await
        .unwrap();
    let task = phone.start_showing().await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let closed = fresh.get().closed.clone();
    assert!(
        !closed.contains(&other),
        "a kept id closed another app's notification {other}: {closed:?}"
    );
    task.abort();
}

/// Row 1303: when the shell restarted while the kernel was down, a card that still waits is
/// posted to the new shell as a new notification (it never showed it) and alerts once; the
/// kept id, now another app's, is never replaced.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kept_ids_of_another_notification_service_replace_no_other_apps_notification() {
    use serde_json::json;
    let phone = phone("shell-stale-replace");
    let world = ShellWorld::phosh();
    let service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;
    phone
        .room
        .notify(json!({"title": "STALE_T2", "priority": "high"}))
        .await
        .unwrap();
    world.sent(1).await;
    task.abort();
    let _ = task.await;
    stop(service).await;
    let fresh = ShellWorld::phosh();
    let _service = fresh.serve(&phone.bus).await;
    let other = other_app_notify(&phone.bus, "OTHER_APP").await;
    let task = phone.start_showing().await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let sent = fresh.get().sent.clone();
    assert!(
        sent.iter()
            .all(|notification| notification.app_name != "Chariox"
                || notification.replaces_id != other),
        "a kept id replaced another app's notification {other}: {sent:?}"
    );
    let posted: Vec<_> = sent
        .iter()
        .filter(|notification| notification.app_name == "Chariox")
        .collect();
    assert_eq!(posted.len(), 1, "the waiting card is posted once: {sent:?}");
    assert_eq!(posted[0].replaces_id, 0);
    assert_eq!(posted[0].summary, "STALE_T2");
    assert_eq!(
        fresh.screen_wakes(1).await,
        1,
        "a shell that never showed it alerts once"
    );
    task.abort();
}

/// Row 1303: kept ids that are not `{service, ids}` say nothing about which service issued them.
/// They are dropped without a close or a replace, and the waiting card is posted fresh.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kept_ids_without_their_service_touch_no_other_apps_notification() {
    use serde_json::json;
    let phone = phone("shell-kept-without-service");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    let card = phone
        .room
        .notify(json!({"title": "BARE_T", "priority": "high"}))
        .await
        .unwrap();
    let other = other_app_notify(&phone.bus, "OTHER_APP").await;
    phone
        .room
        .router
        .runtime_state
        .device_services()
        .save_shell_notification_ids(&std::collections::BTreeMap::from([(card.clone(), other)]))
        .await;
    let task = phone.start_showing().await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let sent = world.get().sent.clone();
    let posted: Vec<_> = sent
        .iter()
        .filter(|notification| notification.app_name == "Chariox")
        .collect();
    assert_eq!(posted.len(), 1, "the waiting card is posted once: {sent:?}");
    assert_eq!(
        posted[0].replaces_id, 0,
        "a bare kept id is never replaced: {sent:?}"
    );
    assert!(!world.get().closed.contains(&other));
    assert_eq!(world.screen_wakes(1).await, 1);
    task.abort();
}

impl Phone {
    /// A question a sub-agent asks and the Room's agent holds; it lives as long as the result.
    async fn held_question(&self, id: &str) -> impl Sized {
        let state = &self.room.router.runtime_state;
        let (room, lead) = (&self.room.session_id, &self.room.agent_id);
        let child = {
            let mut app = self.room.router.app.lock().await;
            let child = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    crate::agent::CreateAgentRequest::new(room.as_str(), "dev-stub")
                        .with_alias("child")
                        .with_parent_agent_id(lead.as_str()),
                )
                .unwrap();
            app.agents()
                .update_agent_config(
                    lead,
                    None,
                    Some(Some(crate::provider::AgentPermissionLevel::Yolo)),
                    None,
                    None,
                )
                .unwrap();
            for agent in [lead.as_str(), child.id()] {
                crate::test_support::admit_room_test_turn(&mut app, room, agent);
            }
            child
        };
        state
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                room,
                crate::session::RuntimeInteraction::new(
                    id,
                    child.id(),
                    crate::session::RuntimeInteractionKind::Choice,
                    crate::session::RuntimeInteractionLevel::Warning,
                    Some("Which colour?".into()),
                    "Pick green or yellow?",
                    vec![crate::session::RuntimeInteractionChoice::new(
                        "green", "Green", "green", None,
                    )],
                    None,
                    None,
                    None,
                ),
            )
            .await
            .unwrap()
    }

    fn hide_leading_agent(&self, hidden: bool) {
        self.room
            .router
            .runtime_state
            .hide_agent_in_session(
                &crate::local::HideAgentRequest {
                    session_id: self.room.session_id.clone(),
                    agent_id: self.room.agent_id.clone(),
                    hidden,
                },
                crate::session::DEFAULT_LOCAL_USER_ID,
            )
            .unwrap();
    }
}

/// Row 3113: a question an agent holds is shown while the panel its card stands in is hidden. It
/// leaves the shell when the panel is shown again, and hiding it once more does not interrupt the
/// person a second time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_question_interrupts_the_person_once_however_often_its_panel_is_hidden() {
    let phone = phone("shell-held-question");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;
    let _answer = phone.held_question("shell-held-once").await;
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    assert!(world.get().sent.is_empty(), "the leading agent answers it");

    phone.hide_leading_agent(true);
    let sent = world.sent(1).await;
    assert_eq!(sent[0].summary, "Which colour?");
    phone.hide_leading_agent(false);
    assert_eq!(world.closed(1).await, vec![sent[0].id]);
    phone.hide_leading_agent(true);
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(world.get().sent.len(), 1, "one notification per question");
    assert_eq!(world.get().screen_wakes, 1);
    task.abort();
}

/// Row 3113: a snooze of the person counts, also for a question an agent still holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_question_snoozed_while_its_panel_is_hidden_notifies_again_when_the_snooze_ends() {
    let phone = phone("shell-held-snooze");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;
    let _answer = phone.held_question("shell-held-snoozed").await;
    phone.hide_leading_agent(true);
    let sent = world.sent(1).await;

    let until_ms = crate::session::unix_epoch_ms() + 3_000;
    phone
        .room
        .set(
            &["shell-held-snoozed"],
            InboxCardChange::Snooze {
                until_ms: Some(until_ms),
            },
        )
        .await
        .unwrap();
    assert_eq!(world.closed(1).await, vec![sent[0].id]);
    assert_eq!(world.get().sent.len(), 1, "quiet while snoozed");
    let sent = world.sent(2).await;
    assert_eq!(sent[1].summary, "Which colour?");
    assert!(crate::session::unix_epoch_ms() >= until_ms);
    task.abort();
}
