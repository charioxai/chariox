//! The shell's notification service as the kernel uses it, against a stand-in on a private bus.
use super::test_bus::PrivateBus;
use super::test_shell::{stop, Sent, ShellWorld};
use super::*;
use crate::test_support::TestTempDir;
use std::time::{Duration, Instant};

struct Machine {
    _temp: TestTempDir,
    bus: PrivateBus,
    services: DeviceServices,
}

fn machine_with(shorten: fn(&mut DeviceWaits)) -> Machine {
    let temp = TestTempDir::new("device-shell");
    let bus = PrivateBus::start(temp.path(), "session");
    let mut environment = bus.environment(temp.path());
    shorten(&mut environment.waits);
    Machine {
        services: DeviceServices::new(environment),
        _temp: temp,
        bus,
    }
}

fn machine() -> Machine {
    machine_with(|_| {})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_session_bus_has_no_shell() {
    let temp = TestTempDir::new("device-shell-server");
    let services = DeviceServices::new(DeviceEnvironment::without_buses(temp.path()));

    assert!(services.shell().await.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_card_is_shown_as_a_chariox_notification_and_replaced_in_place() {
    let machine = machine();
    let world = ShellWorld::phosh();
    let _service = world.serve(&machine.bus).await;
    let mut shell = machine.services.shell().await.unwrap();
    assert!(shell.present());

    let id = shell
        .show(None, "PR #976 is ready", "Two comments left")
        .await
        .unwrap();
    let again = shell
        .show(Some(id), "Reviewer sent 2 more notifications", "")
        .await;

    assert_eq!(again, Some(id), "an update keeps the notification's place");
    assert_eq!(
        world.sent(2).await,
        vec![
            Sent {
                id,
                app_name: "Chariox".into(),
                replaces_id: 0,
                app_icon: String::new(),
                summary: "PR #976 is ready".into(),
                body: "Two comments left".into(),
                actions: vec![],
                desktop_entry: Some("chariox".into()),
                expire_timeout: -1,
            },
            Sent {
                id,
                app_name: "Chariox".into(),
                replaces_id: id,
                app_icon: String::new(),
                summary: "Reviewer sent 2 more notifications".into(),
                body: String::new(),
                actions: vec![],
                desktop_entry: Some("chariox".into()),
                expire_timeout: -1,
            },
        ]
    );
    assert_eq!(
        world.get().capability_reads,
        1,
        "the service is asked once what it can show"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_is_escaped_only_for_a_service_that_reads_the_body_as_markup() {
    let body = "if a < b && b > c: <b>merge</b>";
    for (world, shown) in [
        (
            ShellWorld::phosh(),
            "if a &lt; b &amp;&amp; b &gt; c: &lt;b&gt;merge&lt;/b&gt;",
        ),
        (ShellWorld::default(), body),
    ] {
        let machine = machine();
        let _service = world.serve(&machine.bus).await;
        let mut shell = machine.services.shell().await.unwrap();

        shell.show(None, "a < b", body).await.unwrap();

        let sent = world.sent(1).await;
        assert_eq!(sent[0].body, shown);
        assert_eq!(sent[0].summary, "a < b", "a summary is never markup");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_takes_the_notification_off_the_shell() {
    let machine = machine();
    let world = ShellWorld::phosh();
    let _service = world.serve(&machine.bus).await;
    let mut shell = machine.services.shell().await.unwrap();
    let id = shell.show(None, "Done", "").await.unwrap();

    shell.close(id).await;

    assert_eq!(world.closed(1).await, vec![id]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_without_a_notification_service_shows_nothing_and_sees_one_start_and_stop() {
    let machine = machine_with(|waits| waits.shell_notify = Duration::from_secs(2));
    let mut shell = machine.services.shell().await.unwrap();
    assert!(!shell.present());
    assert_eq!(
        shell.show(None, "Nobody shows this", "").await,
        None,
        "a missing service is not an error anyone sees"
    );

    let world = ShellWorld::phosh();
    let service = world.serve(&machine.bus).await;
    assert_eq!(shell.presence_changed().await, Some(true));
    assert!(shell.show(None, "Shown", "").await.is_some());

    stop(service).await;
    assert_eq!(shell.presence_changed().await, Some(false));
    assert!(!shell.present());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_service_that_starts_again_is_asked_again_what_it_can_show() {
    let machine = machine();
    let plain = ShellWorld::default();
    let first = plain.serve(&machine.bus).await;
    let mut shell = machine.services.shell().await.unwrap();
    shell.show(None, "One", "a & b").await.unwrap();
    assert_eq!(plain.sent(1).await[0].body, "a & b");

    stop(first).await;
    assert_eq!(shell.presence_changed().await, Some(false));
    let phosh = ShellWorld::phosh();
    let _second = phosh.serve(&machine.bus).await;
    assert_eq!(shell.presence_changed().await, Some(true));
    shell.show(None, "Two", "a & b").await.unwrap();

    assert_eq!(phosh.sent(1).await[0].body, "a &amp; b");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_service_that_never_answers_costs_one_short_wait_and_shows_nothing() {
    let machine = machine_with(|waits| waits.shell_notify = Duration::from_millis(400));
    let world = ShellWorld::phosh();
    world.get().hangs = true;
    let _service = world.serve(&machine.bus).await;
    let mut shell = machine.services.shell().await.unwrap();

    let asked = Instant::now();
    let shown = shell.show(None, "Stuck", "").await;
    shell.close(7).await;

    assert_eq!(shown, None);
    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "each call gives up after the shell wait, took {:?}",
        asked.elapsed()
    );
    assert!(world.get().sent.is_empty());
    assert!(world.get().closed.is_empty());
}
