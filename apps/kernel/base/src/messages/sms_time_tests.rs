// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The times ModemManager gives with texts, read over a private bus (row 2188).
use super::sms_backend::{
    linux_dbus::ZbusModemSmsBackend, ModemSmsSendOutcome, SmsBackend, SmsSignal,
};
use super::{MessagesService, SMS_SEND_UNCERTAIN_CODE, SMS_SEND_UNCERTAIN_MESSAGE};
use crate::device_shared::test_bus::PrivateBus;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::local::{SmsDeliveryState, SmsSenderKind};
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

#[derive(Clone)]
enum OutboundSendAction {
    /// Reply immediately with `Ok(())` and set `State = 5` (`sent`).
    Succeed,
    /// Reply immediately with `org.freedesktop.DBus.Error.NoReply` while `State` stays `4`
    /// (`sending`) and transitions to `5` (`sent`) after the given delay.
    NoReplyThenSentAfter(Duration),
    /// Stall longer than `send_timeout` with `State = 0` (`unknown`), matching a carrier/SMSC
    /// that never confirms transmission in time.
    HangUnknown(Duration),
    /// Return ModemManager's own `Message.NetworkTimeout` with `State = 0` (`unknown`).
    ModemNetworkTimeout,
    /// Explicitly reject the SMS with `Message.MeFailure`.
    ExplicitReject,
}

struct OutboundState {
    next_id: usize,
    actions: VecDeque<OutboundSendAction>,
    deleted: Vec<String>,
    deleted_while_sending: Vec<String>,
    sms_states: HashMap<String, std::sync::Arc<std::sync::atomic::AtomicU32>>,
}

struct OutboundMessaging {
    bus: zbus::Connection,
    state: std::sync::Arc<Mutex<OutboundState>>,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Messaging")]
impl OutboundMessaging {
    fn list(&self) -> Vec<OwnedObjectPath> {
        Vec::new()
    }

    async fn create(
        &self,
        _properties: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let (path_str, action, sms_state) = {
            let mut guard = self.state.lock().unwrap();
            let id = guard.next_id;
            guard.next_id += 1;
            let path_str = format!("{ROOT}/SMS/{id}");
            let action = guard
                .actions
                .pop_front()
                .unwrap_or(OutboundSendAction::NoReplyThenSentAfter(Duration::ZERO));
            let sms_state = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(1));
            guard.sms_states.insert(path_str.clone(), sms_state.clone());
            (path_str, action, sms_state)
        };
        let path = OwnedObjectPath::try_from(path_str.as_str()).unwrap();
        self.bus
            .object_server()
            .at(
                path.clone(),
                OutboundSms {
                    state: sms_state,
                    action,
                },
            )
            .await
            .map_err(|err| zbus::fdo::Error::Failed(err.to_string()))?;
        Ok(path)
    }

    fn delete(&self, path: ObjectPath<'_>) -> zbus::fdo::Result<()> {
        let mut guard = self.state.lock().unwrap();
        let path_str = path.as_str().to_string();
        if let Some(sms_state) = guard.sms_states.get(&path_str) {
            if sms_state.load(std::sync::atomic::Ordering::SeqCst) == 4 {
                guard.deleted_while_sending.push(path_str.clone());
            }
        }
        guard.deleted.push(path_str);
        Ok(())
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop")]
enum FakeMmMessageError {
    #[zbus(error)]
    ZBus(zbus::Error),
    #[zbus(name = "DBus.Error.NoReply")]
    NoReply(String),
    #[zbus(name = "ModemManager1.Error.Message.NetworkTimeout")]
    NetworkTimeout(String),
    #[zbus(name = "ModemManager1.Error.Message.MeFailure")]
    MeFailure(String),
}

struct OutboundSms {
    state: std::sync::Arc<std::sync::atomic::AtomicU32>,
    action: OutboundSendAction,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Sms")]
impl OutboundSms {
    async fn send(&self) -> Result<(), FakeMmMessageError> {
        match self.action {
            OutboundSendAction::Succeed => {
                self.state.store(5, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
            OutboundSendAction::NoReplyThenSentAfter(delay) => {
                self.state.store(4, std::sync::atomic::Ordering::SeqCst);
                let state = self.state.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    state.store(5, std::sync::atomic::Ordering::SeqCst);
                });
                Err(FakeMmMessageError::NoReply(
                    "Did not receive a reply before bus timeout".into(),
                ))
            }
            OutboundSendAction::HangUnknown(delay) => {
                self.state.store(0, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(delay).await;
                Ok(())
            }
            OutboundSendAction::ModemNetworkTimeout => {
                self.state.store(0, std::sync::atomic::Ordering::SeqCst);
                Err(FakeMmMessageError::NetworkTimeout("Network timeout".into()))
            }
            OutboundSendAction::ExplicitReject => {
                self.state.store(0, std::sync::atomic::Ordering::SeqCst);
                Err(FakeMmMessageError::MeFailure("ME failure".into()))
            }
        }
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        self.state.load(std::sync::atomic::Ordering::SeqCst)
    }
}

async fn outbound_modem(
    bus: &PrivateBus,
    actions: Vec<OutboundSendAction>,
) -> (zbus::Connection, std::sync::Arc<Mutex<OutboundState>>) {
    let service = bus.serve(SERVICE).await;
    let state = std::sync::Arc::new(Mutex::new(OutboundState {
        next_id: 0,
        actions: actions.into(),
        deleted: Vec::new(),
        deleted_while_sending: Vec::new(),
        sms_states: HashMap::new(),
    }));
    let objects = service.object_server();
    objects
        .at(
            MODEM,
            OutboundMessaging {
                bus: service.clone(),
                state: state.clone(),
            },
        )
        .await
        .unwrap();
    objects.at(ROOT, Objects).await.unwrap();
    (service, state)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn noreply_while_modem_finishes_sending_reconciles_to_sent_and_deletes_only_after_sent() {
    let temp = TestTempDir::new("sms-noreply-reconcile");
    let bus = PrivateBus::start(temp.path(), "system");
    let (_service, state) = outbound_modem(
        &bus,
        vec![OutboundSendAction::NoReplyThenSentAfter(
            Duration::from_millis(200),
        )],
    )
    .await;
    let backend = ZbusModemSmsBackend::for_address(bus.address.clone());
    let res = backend.send_sms("+358400000101", "Late ACK").await;
    assert_eq!(
        res.expect("NoReply while modem transitions 4->5 must reconcile to Sent"),
        ModemSmsSendOutcome::Sent {
            modem_sms_path: format!("{ROOT}/SMS/0"),
        }
    );
    let guard = state.lock().unwrap();
    assert!(
        guard.deleted_while_sending.is_empty(),
        "must not delete /SMS slot while State==4 (sending): {:?}",
        guard.deleted_while_sending
    );
    assert_eq!(guard.deleted, vec![format!("{ROOT}/SMS/0")]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unanswered_send_persists_uncertain_keeps_slot_and_does_not_block_next_send() {
    let temp = TestTempDir::new("sms-uncertain-then-next");
    let bus = PrivateBus::start(temp.path(), "system");
    let (_service, state) = outbound_modem(
        &bus,
        vec![
            OutboundSendAction::HangUnknown(Duration::from_secs(5)),
            OutboundSendAction::Succeed,
        ],
    )
    .await;
    let backend = std::sync::Arc::new(
        ZbusModemSmsBackend::for_address(bus.address.clone())
            .with_send_timeout(Duration::from_millis(300)),
    );
    let store = std::sync::Arc::new(
        DurableKernelStateStore::open(temp.path().join("kernel-state.sqlite")).unwrap(),
    );
    let service = MessagesService::new(backend, store);

    // First send gets no answer within send_timeout: recorded honestly as Sending (not confirmed),
    // never retryable automatically, and its modem /SMS/0 slot is NOT deleted.
    let err = service
        .send_message(
            "owner-1",
            "+15550000101",
            "Unconfirmed US text",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            &err,
            DaemonError::RelayTransport {
                code,
                message,
                retryable: false,
                ..
            } if code == SMS_SEND_UNCERTAIN_CODE && message == SMS_SEND_UNCERTAIN_MESSAGE
        ),
        "expected non-retryable messages_send_uncertain error, got: {err:?}"
    );
    let (threads, _) = service.list_threads("owner-1", None, None).unwrap();
    assert_eq!(threads.len(), 1);
    let (_, msgs) = service
        .get_thread("owner-1", &threads[0].thread_id, None, None)
        .unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].state, SmsDeliveryState::Sending);
    assert_eq!(msgs[0].error_code.as_deref(), Some(SMS_SEND_UNCERTAIN_CODE));
    assert_eq!(
        msgs[0].error_message.as_deref(),
        Some(SMS_SEND_UNCERTAIN_MESSAGE)
    );
    assert!(
        state.lock().unwrap().deleted.is_empty(),
        "unconfirmed /SMS/0 slot must not be deleted"
    );

    // Second send to another number must succeed cleanly without being blocked by the first.
    let (second, _) = service
        .send_message(
            "owner-1",
            "+358400000202",
            "Second text succeeds",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .expect("next send to another number must not be blocked by earlier unconfirmed send");
    assert_eq!(second.state, SmsDeliveryState::Sent);
    assert_eq!(
        state.lock().unwrap().deleted,
        vec![format!("{ROOT}/SMS/1")],
        "only the confirmed /SMS/1 slot should be deleted; unconfirmed /SMS/0 stays untouched"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modem_network_timeout_returns_uncertain_without_deleting_slot() {
    let temp = TestTempDir::new("sms-modem-network-timeout");
    let bus = PrivateBus::start(temp.path(), "system");
    let (_service, state) =
        outbound_modem(&bus, vec![OutboundSendAction::ModemNetworkTimeout]).await;
    let backend = ZbusModemSmsBackend::for_address(bus.address.clone())
        .with_send_timeout(Duration::from_secs(10));
    let started = std::time::Instant::now();
    let outcome = backend
        .send_sms("+15550000101", "TR1M timeout")
        .await
        .expect("ModemManager NetworkTimeout must map to Uncertain, not retryable failure");
    assert_eq!(
        outcome,
        ModemSmsSendOutcome::Uncertain {
            modem_sms_path: format!("{ROOT}/SMS/0"),
        }
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "ModemManager's own NetworkTimeout should settle immediately without waiting full send_timeout"
    );
    assert!(
        state.lock().unwrap().deleted.is_empty(),
        "NetworkTimeout must not delete the /SMS slot"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_modem_rejection_deletes_slot_and_fails_retryably() {
    let temp = TestTempDir::new("sms-explicit-reject");
    let bus = PrivateBus::start(temp.path(), "system");
    let (_service, state) = outbound_modem(&bus, vec![OutboundSendAction::ExplicitReject]).await;
    let backend = std::sync::Arc::new(ZbusModemSmsBackend::for_address(bus.address.clone()));
    let store = std::sync::Arc::new(
        DurableKernelStateStore::open(temp.path().join("kernel-state.sqlite")).unwrap(),
    );
    let service = MessagesService::new(backend, store);
    let err = service
        .send_message(
            "owner-1",
            "+15550000101",
            "Rejected text",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            &err,
            DaemonError::RelayTransport {
                code,
                retryable: true,
                ..
            } if code == "messages_send_failed"
        ),
        "explicit ModemManager rejection must stay retryable messages_send_failed, got: {err:?}"
    );
    assert_eq!(state.lock().unwrap().deleted, vec![format!("{ROOT}/SMS/0")]);
    let (threads, _) = service.list_threads("owner-1", None, None).unwrap();
    let (_, msgs) = service
        .get_thread("owner-1", &threads[0].thread_id, None, None)
        .unwrap();
    assert_eq!(msgs[0].state, SmsDeliveryState::Failed);
    assert_eq!(msgs[0].error_code.as_deref(), Some("messages_send_failed"));
}
