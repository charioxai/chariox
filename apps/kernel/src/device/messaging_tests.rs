//! SMS messaging against a ModemManager stand-in served on a private D-Bus with real
//! `org.freedesktop.ModemManager1.Modem.Messaging` and `org.freedesktop.ModemManager1.Sms`
//! interfaces, signals, and errors.
use super::messaging::{sms_fingerprint, sms_snippet};
use super::test_bus::PrivateBus;
use super::*;
use crate::local::{MessagingCommand, MessagingResult, SmsDirection, SmsMessage, SmsState};
use crate::test_support::TestTempDir;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const MODEM: &str = "/org/freedesktop/ModemManager1/Modem/0";

fn path(value: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(value).unwrap()
}

fn owned(value: Value<'_>) -> OwnedValue {
    OwnedValue::try_from(value).unwrap()
}

#[derive(Clone)]
struct StoredSms {
    path: OwnedObjectPath,
    number: String,
    text: String,
    pdu_type: u32,
    state: u32,
    timestamp: String,
}

struct MockWorld {
    next_id: usize,
    messages: BTreeMap<String, StoredSms>,
    send_fail_error: Option<&'static str>,
    list_access_denied: bool,
    deleted: Vec<String>,
    sent: Vec<(String, String)>,
}

impl MockWorld {
    fn new() -> Self {
        Self {
            next_id: 1,
            messages: BTreeMap::new(),
            send_fail_error: None,
            list_access_denied: false,
            deleted: Vec::new(),
            sent: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct Shared(Arc<Mutex<MockWorld>>);

struct Manager;

#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl Manager {
    fn get_managed_objects(
        &self,
    ) -> HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>> {
        let mut ifaces = HashMap::new();
        ifaces.insert(
            "org.freedesktop.ModemManager1.Modem.Messaging".to_owned(),
            HashMap::new(),
        );
        let mut objects = HashMap::new();
        objects.insert(path(MODEM), ifaces);
        objects
    }
}

struct MockSms {
    id: String,
    shared: Shared,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Sms")]
impl MockSms {
    fn send(&self) -> zbus::fdo::Result<()> {
        let mut world = self.shared.0.lock().unwrap();
        if let Some(err) = world.send_fail_error {
            return Err(zbus::fdo::Error::Failed(err.to_owned()));
        }
        let sms = world
            .messages
            .get_mut(&self.id)
            .ok_or_else(|| zbus::fdo::Error::Failed("not found".into()))?;
        sms.state = 5; // Sent
        sms.pdu_type = 2; // Submit
        sms.timestamp = "2026-12-11T09:00:00Z".to_owned();
        let pair = (sms.number.clone(), sms.text.clone());
        world.sent.push(pair);
        Ok(())
    }

    #[zbus(property)]
    fn number(&self) -> String {
        self.shared
            .0
            .lock()
            .unwrap()
            .messages
            .get(&self.id)
            .map(|s| s.number.clone())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn text(&self) -> String {
        self.shared
            .0
            .lock()
            .unwrap()
            .messages
            .get(&self.id)
            .map(|s| s.text.clone())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn pdu_type(&self) -> u32 {
        self.shared
            .0
            .lock()
            .unwrap()
            .messages
            .get(&self.id)
            .map(|s| s.pdu_type)
            .unwrap_or(0)
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        self.shared
            .0
            .lock()
            .unwrap()
            .messages
            .get(&self.id)
            .map(|s| s.state)
            .unwrap_or(0)
    }

    #[zbus(property)]
    fn timestamp(&self) -> String {
        self.shared
            .0
            .lock()
            .unwrap()
            .messages
            .get(&self.id)
            .map(|s| s.timestamp.clone())
            .unwrap_or_default()
    }
}

struct MockMessaging {
    shared: Shared,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Messaging")]
impl MockMessaging {
    fn list(&self) -> zbus::fdo::Result<Vec<OwnedObjectPath>> {
        let world = self.shared.0.lock().unwrap();
        if world.list_access_denied {
            return Err(zbus::fdo::Error::AccessDenied(
                "not authorized for org.freedesktop.ModemManager1.Messaging".into(),
            ));
        }
        Ok(world.messages.values().map(|s| s.path.clone()).collect())
    }

    async fn create(
        &self,
        properties: HashMap<String, OwnedValue>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let number = properties
            .get("number")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or_default()
            .to_owned();
        let text = properties
            .get("text")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or_default()
            .to_owned();
        let (sms_path, id) = {
            let mut world = self.shared.0.lock().unwrap();
            let idx = world.next_id;
            world.next_id += 1;
            let id = format!("/org/freedesktop/ModemManager1/SMS/{idx}");
            let sms_path = path(&id);
            world.messages.insert(
                id.clone(),
                StoredSms {
                    path: sms_path.clone(),
                    number,
                    text,
                    pdu_type: 2,
                    state: 1, // Stored
                    timestamp: String::new(),
                },
            );
            (sms_path, id)
        };
        server
            .at(
                sms_path.as_ref(),
                MockSms {
                    id,
                    shared: self.shared.clone(),
                },
            )
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(sms_path)
    }

    async fn delete(
        &self,
        sms_path: ObjectPath<'_>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<()> {
        let id = sms_path.as_str().to_owned();
        {
            let mut world = self.shared.0.lock().unwrap();
            if world.messages.remove(&id).is_none() {
                return Err(zbus::fdo::Error::Failed("not found".into()));
            }
            world.deleted.push(id);
        }
        let _ = server.remove::<MockSms, _>(sms_path).await;
        Ok(())
    }

    #[zbus(signal)]
    async fn added(
        emitter: &SignalEmitter<'_>,
        path: ObjectPath<'_>,
        received: bool,
    ) -> zbus::Result<()>;
}

struct Rig {
    _dir: TestTempDir,
    _bus: PrivateBus,
    server: Connection,
    shared: Shared,
    services: DeviceServices,
}

impl Rig {
    async fn start() -> Self {
        let dir = TestTempDir::new("device-messaging");
        let bus = PrivateBus::start(dir.path(), "messaging");
        let shared = Shared(Arc::new(Mutex::new(MockWorld::new())));
        let server = zbus::connection::Builder::address(bus.address.as_str())
            .unwrap()
            .name("org.freedesktop.ModemManager1")
            .unwrap()
            .serve_at("/org/freedesktop/ModemManager1", Manager)
            .unwrap()
            .serve_at(
                MODEM,
                MockMessaging {
                    shared: shared.clone(),
                },
            )
            .unwrap()
            .build()
            .await
            .unwrap();
        let mut env = DeviceEnvironment::without_buses(dir.path());
        env.system_bus = BusAddress::At(bus.address.clone());
        env.waits.event_hold = Duration::from_millis(20);
        let services = DeviceServices::new(env);
        Self {
            _dir: dir,
            _bus: bus,
            server,
            shared,
            services,
        }
    }

    async fn inject_incoming(&self, number: &str, text: &str, timestamp: &str) -> String {
        let (sms_path, id) = {
            let mut world = self.shared.0.lock().unwrap();
            let idx = world.next_id;
            world.next_id += 1;
            let id = format!("/org/freedesktop/ModemManager1/SMS/{idx}");
            let sms_path = path(&id);
            world.messages.insert(
                id.clone(),
                StoredSms {
                    path: sms_path.clone(),
                    number: number.to_owned(),
                    text: text.to_owned(),
                    pdu_type: 1, // Deliver
                    state: 3,    // Received
                    timestamp: timestamp.to_owned(),
                },
            );
            (sms_path, id)
        };
        self.server
            .object_server()
            .at(
                sms_path.as_ref(),
                MockSms {
                    id: id.clone(),
                    shared: self.shared.clone(),
                },
            )
            .await
            .unwrap();
        let iface = self
            .server
            .object_server()
            .interface::<_, MockMessaging>(MODEM)
            .await
            .unwrap();
        MockMessaging::added(iface.signal_emitter(), sms_path.as_ref(), true)
            .await
            .unwrap();
        id
    }
}

#[tokio::test]
async fn messaging_send_list_and_delete_round_trip() {
    let rig = Rig::start().await;

    let sent = rig
        .services
        .handle(DeviceCommand::Messaging(MessagingCommand::Send {
            number: "+491701234567".into(),
            text: "Hello from Chariox".into(),
        }))
        .await
        .unwrap();
    let sent_id = match sent {
        DeviceResult::Messaging {
            messaging: MessagingResult::Sent { message },
        } => {
            assert_eq!(message.number, "+491701234567");
            assert_eq!(message.text, "Hello from Chariox");
            assert_eq!(message.direction, SmsDirection::Outgoing);
            assert_eq!(message.state, SmsState::Sent);
            message.id
        }
        other => panic!("unexpected result: {other:?}"),
    };

    let listed = rig
        .services
        .handle(DeviceCommand::Messaging(MessagingCommand::List))
        .await
        .unwrap();
    match listed {
        DeviceResult::Messaging {
            messaging: MessagingResult::List { messages },
        } => {
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].id, sent_id);
        }
        other => panic!("unexpected list result: {other:?}"),
    }

    let deleted = rig
        .services
        .handle(DeviceCommand::Messaging(MessagingCommand::Delete {
            id: sent_id.clone(),
        }))
        .await
        .unwrap();
    assert_eq!(
        deleted,
        DeviceResult::Messaging {
            messaging: MessagingResult::Deleted { id: sent_id }
        }
    );

    let after = rig
        .services
        .handle(DeviceCommand::Messaging(MessagingCommand::List))
        .await
        .unwrap();
    match after {
        DeviceResult::Messaging {
            messaging: MessagingResult::List { messages },
        } => assert!(messages.is_empty()),
        other => panic!("unexpected list result: {other:?}"),
    }
}

#[tokio::test]
async fn messaging_rejects_invalid_inputs_and_maps_polkit_denial() {
    let rig = Rig::start().await;

    let empty_text = rig
        .services
        .handle(DeviceCommand::Messaging(MessagingCommand::Send {
            number: "+491701234567".into(),
            text: "   ".into(),
        }))
        .await
        .unwrap_err();
    assert!(matches!(
        empty_text,
        DaemonError::MachineRequest { ref code, .. } if code == "device_invalid_input"
    ));

    let bad_id = rig
        .services
        .handle(DeviceCommand::Messaging(MessagingCommand::Delete {
            id: "/org/freedesktop/ModemManager1/Modem/0".into(),
        }))
        .await
        .unwrap_err();
    assert!(matches!(
        bad_id,
        DaemonError::MachineRequest { ref code, .. } if code == "device_invalid_input"
    ));

    rig.shared.0.lock().unwrap().list_access_denied = true;
    let denied = rig
        .services
        .handle(DeviceCommand::Messaging(MessagingCommand::List))
        .await
        .unwrap_err();
    assert!(matches!(
        denied,
        DaemonError::MachineRequest { ref code, .. } if code == "device_permission_denied"
    ));
}

#[tokio::test]
async fn incoming_sms_signal_emits_device_event_with_stable_fingerprint() {
    let rig = Rig::start().await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let watch = tokio::spawn({
        let env = rig.services.environment.clone();
        async move {
            let services = DeviceServices::new(env);
            services.watch_events(tx).await;
        }
    });

    // Wait for watcher to attach and report Present.
    let first = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first, DeviceSignal::Present);

    rig.inject_incoming(
        "+491709876543",
        "Meet at 18:00 by the station?",
        "2026-12-11T09:15:00Z",
    )
    .await;

    let received = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(DeviceSignal::Event(event @ DeviceEvent::SmsReceived { .. })) => return event,
                Some(_) => continue,
                None => panic!("channel closed before SMS event arrived"),
            }
        }
    })
    .await
    .unwrap();

    let expected_fp = sms_fingerprint(
        "+491709876543",
        Some("2026-12-11T09:15:00Z"),
        "Meet at 18:00 by the station?",
    );
    match received {
        DeviceEvent::SmsReceived {
            sender,
            number,
            snippet,
            timestamp,
            fingerprint,
        } => {
            assert_eq!(sender, "+491709876543");
            assert_eq!(number, "+491709876543");
            assert_eq!(snippet, "Meet at 18:00 by the station?");
            assert_eq!(timestamp.as_deref(), Some("2026-12-11T09:15:00Z"));
            assert_eq!(fingerprint, expected_fp);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    watch.abort();
}

#[test]
fn sms_debug_and_redaction_never_leak_number_or_body() {
    let secret_num = "+491705559999";
    let secret_body = "One-time code 842913";
    let cmd = MessagingCommand::Send {
        number: secret_num.into(),
        text: secret_body.into(),
    };
    let dbg_cmd = format!("{cmd:?}");
    assert!(!dbg_cmd.contains(secret_num));
    assert!(!dbg_cmd.contains(secret_body));

    let msg = SmsMessage {
        id: "/org/freedesktop/ModemManager1/SMS/7".into(),
        number: secret_num.into(),
        text: secret_body.into(),
        direction: SmsDirection::Incoming,
        state: SmsState::Received,
        timestamp: Some("2026-12-11T09:00:00Z".into()),
    };
    let dbg_msg = format!("{msg:?}");
    assert!(!dbg_msg.contains(secret_num));
    assert!(!dbg_msg.contains(secret_body));

    let event = DeviceEvent::SmsReceived {
        sender: "Alice".into(),
        number: secret_num.into(),
        snippet: sms_snippet(secret_body),
        timestamp: None,
        fingerprint: sms_fingerprint(secret_num, None, secret_body),
    };
    let dbg_event = format!("{event:?}");
    assert!(!dbg_event.contains(secret_num));
    assert!(!dbg_event.contains(secret_body));
    assert!(!dbg_event.contains("Alice"));

    // Fingerprint normalizes spacing/dashes in phone numbers.
    assert_eq!(
        sms_fingerprint("+49 170-555 9999", Some("t1"), "hi"),
        sms_fingerprint("+491705559999", Some("t1"), "hi"),
    );
}
