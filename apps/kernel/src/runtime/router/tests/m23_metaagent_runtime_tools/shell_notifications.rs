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
async fn normal_priority_notice_stays_in_inbox_without_waking_locked_phone() {
    let phone = phone("shell-normal-quiet");
    let world = ShellWorld::phosh();
    let _service = world.serve(&phone.bus).await;
    let task = phone.start_showing().await;

    let normal_id = phone
        .room
        .notify(serde_json::json!({
            "title": "Background sync finished",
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

    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    assert!(
        world.get().sent.is_empty(),
        "normal-priority notices stay in the center and must not interrupt the OS shell"
    );
    assert_eq!(world.get().screen_wakes, 0);
    assert!(world.get().feedback.is_empty());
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

    let task = phone.restart_showing(task).await;
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    phone
        .device(json!({"op": "lock", "action": "unlock", "pin": "2580"}))
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let sent = world.get().sent.clone();
    assert!(
        sent[1..].iter().all(|later| later.replaces_id == shown),
        "after a restart the kernel only replaces what it showed: {sent:?}"
    );
    let last = sent.last().unwrap();
    assert_eq!(
        (last.summary.as_str(), last.body.as_str()),
        ("RESTART_PRIVATE_TITLE", "RESTART_PRIVATE_BODY")
    );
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

    let task = phone.restart_showing(task).await;
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    phone
        .device(json!({"op": "lock", "action": "set_pin", "new_pin": "2580"}))
        .await;
    phone.device(json!({"op": "lock", "action": "lock"})).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let sent = world.get().sent.clone();
    assert!(
        sent[1..].iter().all(|later| later.replaces_id == shown),
        "after a restart the kernel only replaces what it showed: {sent:?}"
    );
    let last = sent.last().unwrap();
    assert_eq!(
        (last.summary.as_str(), last.body.as_str()),
        ("Notification", "Unlock to view")
    );
    assert_eq!(world.get().screen_wakes, 1);
    assert_eq!(world.get().feedback.len(), 1);
    task.abort();
}
