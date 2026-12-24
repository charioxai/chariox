// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The times ModemManager gives with texts, read over a private bus (row 2188).
use super::sms_backend::{linux_dbus::ZbusModemSmsBackend, SmsBackend, SmsSignal};
use crate::device_shared::test_bus::PrivateBus;
use crate::session::unix_epoch_ms;
use crate::test_support::TestTempDir;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};

const SERVICE: &str = "org.freedesktop.ModemManager1";
const ROOT: &str = "/org/freedesktop/ModemManager1";
const MODEM: &str = "/org/freedesktop/ModemManager1/Modem/0";
const MESSAGING: &str = "org.freedesktop.ModemManager1.Modem.Messaging";
/// 2026-12-20 09:15:00 UTC
const OLD: u64 = 1_797_758_100_000;

struct Objects;
#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl Objects {
    fn get_managed_objects(
        &self,
    ) -> HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>> {
        let modem = OwnedObjectPath::try_from(MODEM).unwrap();
        HashMap::from([(modem, HashMap::from([(MESSAGING.into(), HashMap::new())]))])
    }
}

struct Messaging(Vec<OwnedObjectPath>);
#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Messaging")]
impl Messaging {
    fn list(&self) -> Vec<OwnedObjectPath> {
        self.0.clone()
    }
}

/// A received text whose time is the next of these at each reading; the last one stays.
struct Sms(Mutex<VecDeque<&'static str>>);
#[zbus::interface(name = "org.freedesktop.ModemManager1.Sms")]
impl Sms {
    #[zbus(property)]
    fn state(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn number(&self) -> String {
        "+15550000101".into()
    }
    #[zbus(property)]
    fn text(&self) -> String {
        "Hello".into()
    }
    #[zbus(property)]
    fn timestamp(&self) -> String {
        let mut times = self.0.lock().unwrap();
        let time = times[0];
        if times.len() > 1 {
            times.pop_front();
        }
        time.into()
    }
}

/// A modem with one text for each list of times.
async fn modem(bus: &PrivateBus, texts: &[&[&'static str]]) -> zbus::Connection {
    let service = bus.serve(SERVICE).await;
    let objects = service.object_server();
    let mut paths = Vec::new();
    for (index, times) in texts.iter().enumerate() {
        let path = OwnedObjectPath::try_from(format!("{ROOT}/SMS/{index}")).unwrap();
        let sms = Sms(Mutex::new(times.iter().copied().collect()));
        objects.at(path.clone(), sms).await.unwrap();
        paths.push(path);
    }
    objects.at(MODEM, Messaging(paths)).await.unwrap();
    objects.at(ROOT, Objects).await.unwrap();
    service
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stored_text_never_gets_the_time_it_was_read() {
    let temp = TestTempDir::new("sms-stored-time");
    let bus = PrivateBus::start(temp.path(), "system");
    let _service = modem(
        &bus,
        &[
            &["2026-12-20T10:15:00+01"], // as ModemManager writes a whole-hour offset
            &["2026-12-20T14:45:00+05:30"],
            &["2026-12-20T09:15:00Z"],
            &[""],
            &["not a time"],
            &["", "2026-12-20T10:15:00+01"], // the modem knows it a little later
        ],
    )
    .await;
    let backend = ZbusModemSmsBackend::for_address(bus.address.clone());
    let times: Vec<u64> = backend
        .list_received()
        .await
        .unwrap()
        .iter()
        .map(|item| item.timestamp_ms)
        .collect();
    assert_eq!(times, [OLD, OLD, OLD, 0, 0, OLD]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_from_the_network_keeps_its_time_and_without_one_came_just_now() {
    let temp = TestTempDir::new("sms-arriving-time");
    let bus = PrivateBus::start(temp.path(), "system");
    let service = modem(&bus, &[&["2026-12-20T10:15:00+01"], &[""], &[""]]).await;
    let backend = ZbusModemSmsBackend::for_address(bus.address.clone());
    let mut incoming = backend.subscribe().await.unwrap().unwrap();
    let before = unix_epoch_ms();
    for index in 0..2 {
        let path = ObjectPath::try_from(format!("{ROOT}/SMS/{index}")).unwrap();
        service
            .emit_signal(None::<&str>, MODEM, MESSAGING, "Added", &(path, true))
            .await
            .unwrap();
    }
    // Another property of a stored text changes: it did not arrive now.
    let changed = HashMap::from([("Storage", OwnedValue::from(2u32))]);
    service
        .emit_signal(
            None::<&str>,
            format!("{ROOT}/SMS/2"),
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(
                "org.freedesktop.ModemManager1.Sms",
                changed,
                Vec::<String>::new(),
            ),
        )
        .await
        .unwrap();
    // Two signal streams: the texts may come in another order.
    let mut times = HashMap::new();
    while times.len() < 3 {
        let signal = tokio::time::timeout(Duration::from_secs(20), incoming.recv())
            .await
            .expect("the text is passed on")
            .unwrap();
        if let SmsSignal::Received(item) = signal {
            times.insert(item.dbus_path, item.timestamp_ms);
        }
    }
    let time = |index: usize| times[&format!("{ROOT}/SMS/{index}")];
    assert_eq!((time(0), time(2)), (OLD, 0));
    assert!((before..=unix_epoch_ms()).contains(&time(1)), "{}", time(1));
}
