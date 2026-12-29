// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! What a client's device panels follow, against the stand-in services of a private bus, a
//! stand-in `pw-dump` and a backlight directory: every change a panel shows is said once, what a
//! panel does not show is not, and nothing is followed while nobody watches.
use super::test_bus::PrivateBus;
use super::test_services::*;
use super::*;
use crate::local::{DisplayCommand, SoundCommand};
use crate::test_support::TestTempDir;
use std::future::Future;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use tokio::sync::oneshot;
use zbus::zvariant::Value;

const WAIT: Duration = Duration::from_secs(10);
/// Longer than the time changes are passed on together in.
const SETTLED: Duration = Duration::from_millis(900);

/// Whether the watch hears of a change within `WAIT`.
async fn hears(watch: &mut PanelWatch) -> bool {
    tokio::time::timeout(WAIT, watch.changed()).await.is_ok()
}

/// Nothing is heard for a while.
async fn quiet(watch: &mut PanelWatch) {
    let heard = tokio::time::timeout(SETTLED * 2, watch.changed()).await;
    assert!(heard.is_err(), "a change was said that no panel shows");
}

/// Lets any coalesced notifications still in flight finish before the next check.
async fn settle(watch: &mut PanelWatch) {
    while tokio::time::timeout(SETTLED, watch.changed()).await.is_ok() {}
}

/// Says `change` until the watch hears of it: a follower asks its bus for signals a moment
/// after it is started, and a signal sent before that reaches nobody. Then lets what was said
/// together with it pass, so the next thing said is told apart.
async fn heard_after<F: Future<Output = ()>>(watch: &mut PanelWatch, change: impl Fn() -> F) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        change().await;
        if tokio::time::timeout(Duration::from_millis(200), watch.changed())
            .await
            .is_ok()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the change was never heard"
        );
    }
    settle(watch).await;
}

/// The count part of a mark.
fn count(mark: &str) -> u64 {
    mark.rsplit_once('-').unwrap().1.parse().unwrap()
}

type Following = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

/// A source that hands its `Tell` to the test, counts its starts and runs until it is stopped.
fn source(
    starts: &Arc<AtomicU32>,
    running: &Arc<AtomicU32>,
) -> (impl FnOnce(Tell) -> Following, oneshot::Receiver<Tell>) {
    struct Running(Arc<AtomicU32>);
    impl Drop for Running {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let (hand_over, handed) = oneshot::channel();
    let (starts, running) = (Arc::clone(starts), Arc::clone(running));
    let source = move |tell: Tell| {
        starts.fetch_add(1, Ordering::SeqCst);
        running.fetch_add(1, Ordering::SeqCst);
        let running = Running(running);
        let future: Following = Box::pin(async move {
            let _running = running;
            let _ = hand_over.send(tell);
            std::future::pending::<()>().await;
        });
        future
    };
    (source, handed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changes_said_in_a_burst_are_passed_on_once_at_once_and_once_at_the_end() {
    let panels = Panels::new();
    let (starts, running) = (Arc::default(), Arc::default());
    let (source, handed) = source(&starts, &running);
    let mut watch = panels.follow(Followed::Areas, source);
    let tell = handed.await.unwrap();
    let before = count(&panels.mark(Followed::Areas));

    for _ in 0..20 {
        tell.changed();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(hears(&mut watch).await);
    tokio::time::sleep(Duration::from_millis(1500)).await;

    assert_eq!(
        count(&panels.mark(Followed::Areas)) - before,
        2,
        "twenty changes in a tenth of a second are two: the first, and the rest together"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_follower_runs_only_while_somebody_watches_and_one_serves_every_watch() {
    let panels = Panels::new();
    let (starts, running): (Arc<AtomicU32>, Arc<AtomicU32>) = (Arc::default(), Arc::default());
    let followed = Followed::Area(DeviceArea::Sound);
    assert_eq!(starts.load(Ordering::SeqCst), 0);

    let (first_source, handed) = source(&starts, &running);
    let first = panels.follow(followed, first_source);
    handed.await.unwrap();
    let (second_source, _unused) = source(&starts, &running);
    let second = panels.follow(followed, second_source);
    assert_eq!(starts.load(Ordering::SeqCst), 1, "the second watch shares");
    assert_eq!(running.load(Ordering::SeqCst), 1);

    drop(first);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(running.load(Ordering::SeqCst), 1, "one watch is left");
    drop(second);
    for _ in 0..100 {
        if running.load(Ordering::SeqCst) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(running.load(Ordering::SeqCst), 0, "nobody watches");

    // Whoever comes back cannot know what changed meanwhile: the mark has moved.
    let away = panels.mark(followed);
    let (third_source, handed) = source(&starts, &running);
    let _third = panels.follow(followed, third_source);
    handed.await.unwrap();
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    assert_eq!(count(&panels.mark(followed)), count(&away) + 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_level_of_a_voice_reaches_the_lock_screen_without_the_pause_between_changes() {
    let temp = TestTempDir::new("device-panel-talk");
    let services = DeviceServices::new(DeviceEnvironment::without_buses(temp.path()));
    let mut watch = services.follow(Followed::Area(DeviceArea::Lock));
    for level in 1..=8 {
        services.show_talk(Some(crate::local::LockTalk {
            levels: vec![level],
            ..crate::local::LockTalk::new(crate::local::LockTalkState::Listening)
        }));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), watch.changed())
                .await
                .is_ok(),
            "level {level} waited for the pause"
        );
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_made_through_the_kernel_is_said_and_one_nobody_watches_costs_nothing() {
    let temp = TestTempDir::new("device-panel-request");
    let services = DeviceServices::new(DeviceEnvironment::without_buses(temp.path()));
    let display = Followed::Area(DeviceArea::Display);
    let unwatched = services.panels.mark(display);
    let set = || {
        services.handle(DeviceCommand::Display(DisplayCommand::SetBrightness {
            percent: 40,
        }))
    };

    // This machine has no backlight: the request is refused, and was still a try to change.
    set().await.unwrap_err();
    assert_eq!(services.panels.mark(display), unwatched);

    let mut watch = services.follow(display);
    set().await.unwrap_err();
    assert!(hears(&mut watch).await);

    // A read changes nothing and says nothing.
    services
        .handle(DeviceCommand::Display(DisplayCommand::Status))
        .await
        .unwrap_err();
    quiet(&mut watch).await;
}

struct Phone {
    _temp: TestTempDir,
    bus: PrivateBus,
    services: DeviceServices,
    /// The test's own connection, to ask the bus who is on it.
    asking: Connection,
}

/// A machine whose system bus is a private one.
async fn phone() -> Phone {
    let temp = TestTempDir::new("device-panel");
    let bus = PrivateBus::start(temp.path(), "system");
    let asking = zbus::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .build()
        .await
        .unwrap();
    Phone {
        services: DeviceServices::new(bus.environment(temp.path())),
        _temp: temp,
        bus,
        asking,
    }
}

impl Phone {
    /// The connections on the bus, the test's own left out.
    async fn connections(&self) -> usize {
        let names = zbus::fdo::DBusProxy::new(&self.asking)
            .await
            .unwrap()
            .list_names()
            .await
            .unwrap();
        names
            .iter()
            .filter(|name| name.as_str().starts_with(':'))
            .count()
            - 1
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wifi_panel_hears_its_switch_its_networks_and_strength_by_five_points() {
    let phone = phone().await;
    let service = NetworkWorld::online().serve(&phone.bus).await;
    let access_point = "/org/freedesktop/NetworkManager/AccessPoint/7";
    let says = |path: &'static str,
                interface: &'static str,
                property: &'static str,
                value: Value<'static>| {
        properties_changed(&service, path, interface, vec![(property, value)])
    };
    let strength = |level: u8| {
        says(
            access_point,
            "org.freedesktop.NetworkManager.AccessPoint",
            "Strength",
            Value::from(level),
        )
    };
    assert_eq!(phone.connections().await, 1, "only NetworkManager");
    let mut watch = phone.services.follow(Followed::Area(DeviceArea::Network));

    heard_after(&mut watch, || {
        says(
            NETWORK_MANAGER_PATH,
            NETWORK_MANAGER,
            "WirelessEnabled",
            Value::from(false),
        )
    })
    .await;
    assert_eq!(phone.connections().await, 2, "one follower");

    // Row 1801: Wi-Fi took over from mobile data; what a call offers changes with it.
    tokio::time::sleep(SETTLED).await;
    says(
        NETWORK_MANAGER_PATH,
        NETWORK_MANAGER,
        "PrimaryConnectionType",
        Value::from("802-11-wireless"),
    )
    .await;
    assert!(hears(&mut watch).await, "the primary connection changed");
    tokio::time::sleep(SETTLED).await;

    strength(60).await;
    assert!(hears(&mut watch).await, "a strength first heard counts");
    tokio::time::sleep(SETTLED).await;
    strength(63).await;
    strength(57).await;
    says(
        access_point,
        "org.freedesktop.NetworkManager.AccessPoint",
        "LastSeen",
        Value::from(1234i32),
    )
    .await;
    quiet(&mut watch).await;
    strength(66).await;
    assert!(hears(&mut watch).await, "six points from where it counted");
    tokio::time::sleep(SETTLED).await;

    for (path, interface, property, value) in [
        (
            "/org/freedesktop/NetworkManager/Devices/3",
            "org.freedesktop.NetworkManager.Device.Wireless",
            "AccessPoints",
            Value::from(vec![access_point]),
        ),
        (
            "/org/freedesktop/NetworkManager/Devices/3",
            "org.freedesktop.NetworkManager.Device",
            "State",
            Value::from(100u32),
        ),
        (
            "/org/freedesktop/NetworkManager/Settings",
            "org.freedesktop.NetworkManager.Settings",
            "Connections",
            Value::from(vec!["/org/freedesktop/NetworkManager/Settings/1"]),
        ),
    ] {
        says(path, interface, property, value).await;
        assert!(hears(&mut watch).await, "{interface} {property}");
        tokio::time::sleep(SETTLED).await;
    }

    drop(watch);
    for _ in 0..100 {
        if phone.connections().await == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        phone.connections().await,
        1,
        "nothing is followed once nobody watches"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bluetooth_panel_hears_its_devices_and_not_the_strengths_of_a_scan() {
    let phone = phone().await;
    let bluez = ObjectsWorld::default();
    headset(&bluez, false);
    let service = bluez.serve(&phone.bus, BLUEZ, "/").await;
    let device = |property: &'static str, value: Value<'static>| {
        properties_changed(
            &service,
            HEADSET_PATH,
            BLUEZ_DEVICE,
            vec![(property, value)],
        )
    };
    let mut watch = phone.services.follow(Followed::Area(DeviceArea::Bluetooth));

    heard_after(&mut watch, || device("Connected", Value::from(true))).await;
    device("RSSI", Value::from(-61i16)).await;
    device("TxPower", Value::from(4i16)).await;
    quiet(&mut watch).await;

    device("Paired", Value::from(true)).await;
    assert!(hears(&mut watch).await);
    tokio::time::sleep(SETTLED).await;
    properties_changed(
        &service,
        ADAPTER_PATH,
        "org.bluez.Adapter1",
        vec![("Discovering", Value::from(true))],
    )
    .await;
    assert!(hears(&mut watch).await);
    tokio::time::sleep(SETTLED).await;
    properties_changed(
        &service,
        HEADSET_PATH,
        "org.bluez.Battery1",
        vec![("Percentage", Value::from(80u8))],
    )
    .await;
    assert!(hears(&mut watch).await);
    tokio::time::sleep(SETTLED).await;

    // A device comes into range: BlueZ adds its object.
    let added: HashMap<&str, HashMap<&str, Value<'_>>> =
        HashMap::from([(BLUEZ_DEVICE, HashMap::new())]);
    service
        .emit_signal(
            None::<&str>,
            "/",
            "org.freedesktop.DBus.ObjectManager",
            "InterfacesAdded",
            &(
                zbus::zvariant::ObjectPath::from_static_str_unchecked(
                    "/org/bluez/hci0/dev_00_11_22_33_44_55",
                ),
                added,
            ),
        )
        .await
        .unwrap();
    assert!(hears(&mut watch).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mobile_panel_hears_the_modem_its_data_connection_and_signal_by_five_points() {
    let phone = phone().await;
    let modems = ObjectsWorld::default();
    modem(&modems, LOCK_NONE, Some(REGISTERED_HOME));
    let modem_manager = modems
        .serve(&phone.bus, MODEM_MANAGER, MODEM_MANAGER_PATH)
        .await;
    let network_manager = NetworkWorld::online().serve(&phone.bus).await;
    let modem_says = |interface: &'static str, property: &'static str, value: Value<'static>| {
        properties_changed(
            &modem_manager,
            MODEM_PATH,
            interface,
            vec![(property, value)],
        )
    };
    // ModemManager writes the quality with whether it was measured just now.
    let quality = |percent: u32| {
        let measured = zbus::zvariant::Structure::from((percent, true));
        modem_says(MODEM_INTERFACE, "SignalQuality", Value::from(measured))
    };
    let mut watch = phone.services.follow(Followed::Area(DeviceArea::Modem));

    heard_after(&mut watch, || {
        modem_says(
            MODEM_3GPP_INTERFACE,
            "OperatorName",
            Value::from("Movistar"),
        )
    })
    .await;

    quality(50).await;
    assert!(hears(&mut watch).await, "a quality first heard counts");
    tokio::time::sleep(SETTLED).await;
    quality(53).await;
    quality(46).await;
    quiet(&mut watch).await;
    quality(55).await;
    assert!(hears(&mut watch).await, "five points from where it counted");
    tokio::time::sleep(SETTLED).await;

    modem_says(
        MODEM_INTERFACE,
        "AccessTechnologies",
        Value::from(1u32 << 14),
    )
    .await;
    assert!(hears(&mut watch).await);
    tokio::time::sleep(SETTLED).await;

    // Row 1801: whether a call takes away the internet; what a call offers changes with it.
    modem_says(
        MODEM_3GPP_INTERFACE,
        "PacketServiceState",
        Value::from(1u32),
    )
    .await;
    assert!(hears(&mut watch).await, "mobile data came or went");
    tokio::time::sleep(SETTLED).await;

    // SIM removal/insertion & dual-SIM slot changes wake the panel immediately.
    modem_says(MODEM_INTERFACE, "PrimarySimSlot", Value::from(2u32)).await;
    assert!(hears(&mut watch).await, "PrimarySimSlot change wakes panel");
    tokio::time::sleep(SETTLED).await;

    modem_says(
        MODEM_INTERFACE,
        "SimSlots",
        Value::from(vec![zbus::zvariant::ObjectPath::from_static_str_unchecked(
            "/org/freedesktop/ModemManager1/SIM/2",
        )]),
    )
    .await;
    assert!(hears(&mut watch).await, "SimSlots change wakes panel");
    tokio::time::sleep(SETTLED).await;

    // Mobile data is NetworkManager's: its switch, and the roaming setting of the saved
    // connection, which the phone's own settings change.
    properties_changed(
        &network_manager,
        NETWORK_MANAGER_PATH,
        NETWORK_MANAGER,
        vec![("WwanEnabled", Value::from(false))],
    )
    .await;
    assert!(hears(&mut watch).await);
    tokio::time::sleep(SETTLED).await;
    network_manager
        .emit_signal(
            None::<&str>,
            "/org/freedesktop/NetworkManager/Settings/4",
            "org.freedesktop.NetworkManager.Settings.Connection",
            "Updated",
            &(),
        )
        .await
        .unwrap();
    assert!(hears(&mut watch).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_battery_panel_hears_each_percent_and_the_charger() {
    let phone = phone().await;
    let upower = UPowerWorld::charging_at(60.0);
    let service = upower.serve(&phone.bus).await;
    let mut watch = phone.services.follow(Followed::Area(DeviceArea::Power));

    heard_after(&mut watch, || {
        properties_changed(
            &service,
            DISPLAY_DEVICE,
            UPOWER_DEVICE,
            vec![("Percentage", Value::from(61.0))],
        )
    })
    .await;

    properties_changed(
        &service,
        "/org/freedesktop/UPower",
        UPOWER,
        vec![("OnBattery", Value::from(true))],
    )
    .await;
    assert!(hears(&mut watch).await);
    tokio::time::sleep(SETTLED).await;
    // The battery's own measurements are not on the panel.
    properties_changed(
        &service,
        DISPLAY_DEVICE,
        UPOWER_DEVICE,
        vec![
            ("EnergyRate", Value::from(3.4)),
            ("Voltage", Value::from(4.1)),
        ],
    )
    .await;
    quiet(&mut watch).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_list_of_areas_hears_a_service_start_and_stop() {
    let phone = phone().await;
    let mut watch = phone.services.follow(Followed::Areas);
    heard_after(&mut watch, || async {
        let service = phone.bus.serve(MODEM_MANAGER).await;
        service.release_name(MODEM_MANAGER).await.unwrap();
    })
    .await;

    let service = phone.bus.serve(BLUEZ).await;
    assert!(hears(&mut watch).await, "BlueZ started");
    tokio::time::sleep(SETTLED).await;
    service.release_name(BLUEZ).await.unwrap();
    assert!(hears(&mut watch).await, "BlueZ stopped");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_list_of_areas_hears_a_battery_presence_change() {
    let phone = phone().await;
    let upower = UPowerWorld::charging_at(60.0);
    let service = upower.serve(&phone.bus).await;
    let mut watch = phone.services.follow(Followed::Areas);
    heard_after(&mut watch, || async {
        properties_changed(
            &service,
            DISPLAY_DEVICE,
            UPOWER_DEVICE,
            vec![("IsPresent", Value::from(false))],
        )
        .await;
    })
    .await;

    properties_changed(
        &service,
        DISPLAY_DEVICE,
        UPOWER_DEVICE,
        vec![
            ("IsPresent", Value::from(true)),
            ("Type", Value::from(2u32)),
        ],
    )
    .await;
    assert!(hears(&mut watch).await, "battery present change heard");
}

/// `pw-dump --monitor` as a stand-in: it notes that it runs and prints whatever is appended to
/// the file `changes`, as the real one prints each change of PipeWire's objects.
const PW_DUMP: &str = r#"#!/bin/sh
state=STATE
[ "$1" = "--monitor" ] || exit 1
echo $$ > "$state/monitor.pid"
exec tail -n +1 -f "$state/changes"
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sound_panel_hears_pipewire_through_one_monitor_that_runs_only_while_watched() {
    let temp = TestTempDir::new("device-panel-sound");
    let state = temp.path().join("state");
    let runtime = temp.path().join("runtime");
    let tools = temp.path().join("bin");
    for dir in [&state, &runtime, &tools] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let _pipewire = std::os::unix::net::UnixListener::bind(runtime.join("pipewire-0")).unwrap();
    std::fs::write(state.join("changes"), "[]\n").unwrap();
    for (tool, script) in [("pw-dump", PW_DUMP), ("wpctl", "#!/bin/sh\nexit 1\n")] {
        let file = tools.join(tool);
        std::fs::write(&file, script.replace("STATE", state.to_str().unwrap())).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let services = DeviceServices::new(DeviceEnvironment {
        runtime_dir: Some(runtime),
        tool_path: Some(tools.into_os_string()),
        ..DeviceEnvironment::without_buses(temp.path())
    });
    let pid_file = state.join("monitor.pid");
    let append = |line: &'static str| {
        use std::io::Write as _;
        let mut changes = std::fs::OpenOptions::new()
            .append(true)
            .open(state.join("changes"))
            .unwrap();
        writeln!(changes, "{line}").unwrap();
    };

    // A request reads the state with a tool of its own run and starts no monitor.
    let _ = services
        .handle(DeviceCommand::Sound(SoundCommand::Status))
        .await;
    assert!(!pid_file.exists(), "nobody watches: no monitor runs");

    let mut watch = services.follow(Followed::Area(DeviceArea::Sound));
    heard_after(&mut watch, || async {
        append(r#"[{"id":47,"info":{"params":{"Props":[{"volume":0.5}]}}}]"#)
    })
    .await;
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    // A process that ended is gone or waits to be collected.
    let stat = std::path::PathBuf::from(format!("/proc/{}/stat", pid.trim()));
    let runs = || std::fs::read_to_string(&stat).is_ok_and(|stat| !stat.contains(") Z "));
    assert!(runs(), "one monitor runs while the panel is watched");

    append(r#"[{"id":47,"info":{"params":{"Props":[{"mute":true}]}}}]"#);
    assert!(hears(&mut watch).await);

    drop(watch);
    for _ in 0..200 {
        if !runs() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!runs(), "the monitor stops with the last watch");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_1362_sound_monitor_ignores_client_and_non_audio_churn_without_looping() {
    let temp = TestTempDir::new("device-panel-sound-filter");
    let state = temp.path().join("state");
    let runtime = temp.path().join("runtime");
    let tools = temp.path().join("bin");
    for dir in [&state, &runtime, &tools] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let _pipewire = std::os::unix::net::UnixListener::bind(runtime.join("pipewire-0")).unwrap();
    std::fs::write(
        state.join("changes"),
        concat!(
            r#"[{"id":10,"type":"PipeWire:Interface:Client","info":{}},"#,
            r#"{"id":36,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[{"key":"default.audio.sink","value":{"name":"speaker"}}]},"#,
            r#"{"id":47,"type":"PipeWire:Interface:Node","info":{"state":"idle","props":{"media.class":"Audio/Sink","node.name":"speaker","node.description":"Speaker"},"params":{"Props":[{"volume":0.5,"mute":false}]}}}]"#,
            "\n"
        ),
    )
    .unwrap();
    for (tool, script) in [("pw-dump", PW_DUMP), ("wpctl", "#!/bin/sh\nexit 1\n")] {
        let file = tools.join(tool);
        std::fs::write(&file, script.replace("STATE", state.to_str().unwrap())).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let services = DeviceServices::new(DeviceEnvironment {
        runtime_dir: Some(runtime),
        tool_path: Some(tools.into_os_string()),
        ..DeviceEnvironment::without_buses(temp.path())
    });
    let append = |line: &'static str| {
        use std::io::Write as _;
        let mut changes = std::fs::OpenOptions::new()
            .append(true)
            .open(state.join("changes"))
            .unwrap();
        writeln!(changes, "{line}").unwrap();
    };

    let mut watch = services.follow(Followed::Area(DeviceArea::Sound));
    assert!(hears(&mut watch).await, "initial dump notifies once");
    tokio::time::sleep(SETTLED).await;
    while tokio::time::timeout(Duration::from_millis(50), watch.changed())
        .await
        .is_ok()
    {}

    // Simulate `pw-dump` and `wpctl get-volume` connecting/disconnecting as PipeWire clients,
    // libcamera touching a Video/Source node and Video/Device, and an Audio/Sink flipping state
    // without changing volume, mute, name, or default device.
    append(
        r#"[{"id":99,"type":"PipeWire:Interface:Client","info":{"props":{"application.name":"wpctl"}}}]"#,
    );
    append(
        r#"[{"id":60,"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Video/Source","node.name":"imx519"}}}]"#,
    );
    append(
        r#"[{"id":61,"type":"PipeWire:Interface:Device","info":{"props":{"media.class":"Video/Device"},"params":{"Route":[{"index":0}]}}}]"#,
    );
    append(r#"[{"id":99,"info":null}]"#);
    append(
        r#"[{"id":47,"type":"PipeWire:Interface:Node","info":{"state":"suspended","props":{"media.class":"Audio/Sink","node.name":"speaker","node.description":"Speaker"},"params":{"Props":[{"volume":0.5,"mute":false}]}}}]"#,
    );
    quiet(&mut watch).await;

    // Real volume change on the Audio/Sink is heard immediately.
    append(
        r#"[{"id":47,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Audio/Sink","node.name":"speaker","node.description":"Speaker"},"params":{"Props":[{"volume":0.75,"mute":false}]}}}]"#,
    );
    assert!(hears(&mut watch).await, "real volume change must notify");
    tokio::time::sleep(SETTLED).await;

    // Hardware mixer route volume/mute update on PipeWire:Interface:Device (Audio/Device) notifies.
    append(
        r#"[{"id":45,"type":"PipeWire:Interface:Device","info":{"props":{"media.class":"Audio/Device"},"params":{"Route":[{"index":1,"props":{"channelVolumes":[0.4,0.4],"mute":false}}]}}}]"#,
    );
    assert!(
        hears(&mut watch).await,
        "Audio/Device hardware route change must notify"
    );
    tokio::time::sleep(SETTLED).await;

    // Default sink change in `default` metadata is heard immediately.
    append(
        r#"[{"id":36,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[{"key":"default.audio.sink","value":{"name":"headphones"}}]}]"#,
    );
    assert!(
        hears(&mut watch).await,
        "default audio sink metadata change must notify"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_1362_sound_monitor_backs_off_when_pw_dump_exits_repeatedly() {
    let temp = TestTempDir::new("device-panel-sound-backoff");
    let state = temp.path().join("state");
    let runtime = temp.path().join("runtime");
    let tools = temp.path().join("bin");
    for dir in [&state, &runtime, &tools] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let socket = runtime.join("pipewire-0");
    std::fs::write(&socket, b"").unwrap();
    let pw_dump = tools.join("pw-dump");
    std::fs::write(
        &pw_dump,
        format!(
            "#!/bin/sh\nprintf 'start\\n' >> '{}/starts'\nexit 1\n",
            state.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&pw_dump, std::fs::Permissions::from_mode(0o755)).unwrap();
    let wpctl = tools.join("wpctl");
    std::fs::write(&wpctl, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&wpctl, std::fs::Permissions::from_mode(0o755)).unwrap();

    let services = DeviceServices::new(DeviceEnvironment {
        runtime_dir: Some(runtime),
        tool_path: Some(tools.into_os_string()),
        ..DeviceEnvironment::without_buses(temp.path())
    });
    let _watch = services.follow(Followed::Area(DeviceArea::Sound));
    for _ in 0..5 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        std::fs::write(&socket, b"x").unwrap();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let starts = std::fs::read_to_string(state.join("starts"))
        .map(|text| text.lines().count())
        .unwrap_or(0);
    assert!(
        starts <= 2,
        "rapidly exiting pw-dump --monitor must back off instead of respawning in a tight loop (starts={starts})"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_display_panel_hears_the_backlight_change_whoever_set_it() {
    let temp = TestTempDir::new("device-panel-display");
    let panel = temp.path().join("backlight").join("ae94000.dsi.0");
    std::fs::create_dir_all(&panel).unwrap();
    std::fs::write(panel.join("max_brightness"), "1023\n").unwrap();
    std::fs::write(panel.join("brightness"), "512\n").unwrap();
    let services = DeviceServices::new(DeviceEnvironment {
        backlight_dir: temp.path().join("backlight"),
        ..DeviceEnvironment::without_buses(temp.path())
    });
    let mut watch = services.follow(Followed::Area(DeviceArea::Display));

    // The phone shell's slider writes the backlight's file.
    heard_after(&mut watch, || async {
        std::fs::write(panel.join("brightness"), "200\n").unwrap();
    })
    .await;

    // A write empties the file before it fills it, and a panel may hear that as one change or as
    // two. Here the parts come apart, so both are said: the second only after the first was heard.
    let mut file = std::fs::File::create(panel.join("brightness")).unwrap();
    assert!(hears(&mut watch).await);
    std::io::Write::write_all(&mut file, b"900\n").unwrap();
    drop(file);
    assert!(hears(&mut watch).await);
    // Whoever reads the area after the last change sees what was written.
    let DeviceResult::Display { display } = services
        .handle(DeviceCommand::Display(DisplayCommand::Status))
        .await
        .unwrap()
    else {
        panic!("the display's status was asked for");
    };
    assert_eq!(display.brightness_percent, 88);

    // Drain any coalesced follow-up from the create+write burst before asserting reads stay quiet.
    settle(&mut watch).await;
    // Reading the file, as every status does, is no change.
    let _ = std::fs::read_to_string(panel.join("brightness")).unwrap();
    quiet(&mut watch).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn heard_after_drains_delayed_coalesced_changes_before_returning() {
    let panels = Panels::new();
    let (starts, running) = (Arc::default(), Arc::default());
    let (source, handed) = source(&starts, &running);
    let mut watch = panels.follow(Followed::Area(DeviceArea::Display), source);
    let tell = handed.await.unwrap();

    let triggered = Arc::new(AtomicU32::new(0));
    heard_after(&mut watch, || {
        let tell = tell.clone();
        let triggered = Arc::clone(&triggered);
        async move {
            if triggered.fetch_add(1, Ordering::SeqCst) == 0 {
                // Immediate change (t=0), a first follow-up coalesced at ~500 ms, and a second
                // follow-up arriving just after that window (~550 ms) coalesced at ~1000 ms.
                tell.changed();
                let follow = tell.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    follow.changed();
                    tokio::time::sleep(Duration::from_millis(540)).await;
                    follow.changed();
                });
            }
        }
    })
    .await;

    quiet(&mut watch).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_modem_that_stopped_for_good_is_said_and_asks_for_a_restart() {
    let temp = TestTempDir::new("device-modem-guard");
    let system = PrivateBus::start(temp.path(), "system");
    let _modem_manager = system.serve("org.freedesktop.ModemManager1").await;
    let state = temp.path().join("state");
    std::fs::write(&state, "idle\n").unwrap();
    let services = DeviceServices::new(DeviceEnvironment {
        modem_guard_state: state.clone(),
        ..system.environment(temp.path())
    });
    let modem = || async {
        let DeviceResult::Areas { areas } = services.handle(DeviceCommand::Areas).await.unwrap()
        else {
            panic!("the areas were asked for");
        };
        let row = areas.into_iter().find(|row| row.area == DeviceArea::Modem);
        row.unwrap().availability
    };
    let here = DeviceAvailability::Available {
        service: "ModemManager".into(),
    };
    let mut watch = services.follow(Followed::Areas);

    // The first crash: the modem comes back by itself.
    heard_after(&mut watch, || async {
        std::fs::write(&state, "recovering\n").unwrap();
    })
    .await;
    assert_eq!(modem().await, here);

    // The second: ModemManager still runs, and the modem stays away.
    std::fs::write(&state, "dead\n").unwrap();
    assert!(hears(&mut watch).await);
    assert_eq!(
        modem().await,
        DeviceAvailability::Absent {
            reason: modem_guard::STOPPED.into()
        }
    );

    tokio::time::sleep(SETTLED).await;
    std::fs::write(&state, "idle\n").unwrap();
    assert!(hears(&mut watch).await);
    assert_eq!(modem().await, here);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_buses_or_devices_follows_nothing_and_says_nothing() {
    let phone_temp = TestTempDir::new("device-panel-server");
    let services = DeviceServices::new(DeviceEnvironment::without_buses(phone_temp.path()));
    let mut watches: Vec<PanelWatch> = std::iter::once(Followed::Areas)
        .chain(DeviceArea::ALL.into_iter().map(Followed::Area))
        .map(|followed| services.follow(followed))
        .collect();

    for watch in &mut watches {
        let heard = tokio::time::timeout(Duration::from_millis(300), watch.changed()).await;
        assert!(heard.is_err());
    }
}

#[tokio::test]
async fn row1435_reads_reuse_the_bus_until_disconnect() {
    let phone = phone().await;
    let first = phone.services.connect(Bus::System, WAIT).await.unwrap();
    let second = phone.services.connect(Bus::System, WAIT).await.unwrap();
    assert_eq!(first.unique_name(), second.unique_name());
    let separate = phone
        .services
        .connect(Bus::System, Duration::from_secs(5))
        .await
        .unwrap();
    assert_ne!(first.unique_name(), separate.unique_name());
    assert_eq!(
        first.unique_name(),
        phone
            .services
            .connect(Bus::System, WAIT)
            .await
            .unwrap()
            .unique_name()
    );
    let original = first.unique_name().unwrap().to_string();
    first.close().await.unwrap();
    let next = phone.services.connect(Bus::System, WAIT).await.unwrap();
    assert_ne!(original, next.unique_name().unwrap().as_str());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1435_rapid_signal_strength_flapping_is_rate_limited_and_suppresses_flap_back() {
    let phone = phone().await;
    let service = NetworkWorld::online().serve(&phone.bus).await;
    let access_point = "/org/freedesktop/NetworkManager/AccessPoint/9";
    let strength = |level: u8| {
        properties_changed(
            &service,
            access_point,
            "org.freedesktop.NetworkManager.AccessPoint",
            vec![("Strength", Value::from(level))],
        )
    };
    let mut watch = phone.services.follow(Followed::Area(DeviceArea::Network));
    heard_after(&mut watch, || {
        properties_changed(
            &service,
            NETWORK_MANAGER_PATH,
            NETWORK_MANAGER,
            vec![("WirelessEnabled", Value::from(true))],
        )
    })
    .await;

    // First strength reading wakes once.
    strength(60).await;
    assert!(hears(&mut watch).await, "initial strength reading counts");
    tokio::time::sleep(SETTLED).await;

    // Rapid flapping that returns within 5 points of 60 during the 2s cooldown must produce 0 wakes.
    strength(48).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    strength(70).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    strength(62).await;
    let flap_wake = tokio::time::timeout(Duration::from_millis(2400), watch.changed()).await;
    assert!(
        flap_wake.is_err(),
        "signal strength that flaps back within LEVEL_STEP during cooldown must not wake panel"
    );

    // A sustained change past cooldown wakes cleanly.
    strength(75).await;
    assert!(
        hears(&mut watch).await,
        "sustained >=5 point change after cooldown must wake panel"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1435_panels_share_one_listener_until_the_last_watch_drops() {
    let phone = phone().await;
    let service = NetworkWorld::online().serve(&phone.bus).await;
    let mut net = phone.services.follow(Followed::Area(DeviceArea::Network));
    let mut areas = phone.services.follow(Followed::Areas);
    assert!(hears(&mut areas).await);
    heard_after(&mut net, || {
        properties_changed(
            &service,
            NETWORK_MANAGER_PATH,
            NETWORK_MANAGER,
            vec![("WirelessEnabled", Value::from(true))],
        )
    })
    .await;
    assert_eq!(
        phone.connections().await,
        2,
        "one service and one shared listener"
    );
    drop(areas);
    let strength = |value: u8| {
        properties_changed(
            &service,
            "/org/freedesktop/NetworkManager/AccessPoint/9",
            "org.freedesktop.NetworkManager.AccessPoint",
            vec![("Strength", Value::from(value))],
        )
    };
    strength(40).await;
    assert!(hears(&mut net).await);
    strength(80).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(4), net.changed())
            .await
            .is_ok(),
        "a final level change during cooldown must be delivered even without a later signal"
    );
    drop(net);
    tokio::time::timeout(WAIT, async {
        while phone.connections().await != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("last drop closes the listener");
}
