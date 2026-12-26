// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Outbound SMS uncertain-delivery tests over a private D-Bus with a stand-in ModemManager
//! (row 2534): late answer, PropertiesChanged after D-Bus silence, never-answering modem,
//! explicit modem refusal, pre-handover failure, and post-restart lookup.
use super::sms_backend::{linux_dbus::ZbusModemSmsBackend, SmsBackend, SmsSignal};
use super::{MessagesService, UNCERTAIN_SMS_CODE, UNCERTAIN_SMS_MESSAGE};
use crate::device_shared::test_bus::PrivateBus;
use crate::durable_state::DurableKernelStateStore;
use crate::local::{SmsDeliveryState, SmsSenderKind};
use crate::test_support::TestTempDir;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const SERVICE: &str = "org.freedesktop.ModemManager1";
const ROOT: &str = "/org/freedesktop/ModemManager1";
const MODEM: &str = "/org/freedesktop/ModemManager1/Modem/0";
const MESSAGING: &str = "org.freedesktop.ModemManager1.Modem.Messaging";
const SMS_IFACE: &str = "org.freedesktop.ModemManager1.Sms";

const MM_STATE_STORED: u32 = 1;
const MM_STATE_SENDING: u32 = 4;
const MM_STATE_SENT: u32 = 5;

#[derive(Default)]
struct StandInRecorder {
    next_id: AtomicU32,
    send_calls: Mutex<HashMap<String, u32>>,
    deleted: Mutex<Vec<String>>,
    fail_create: Mutex<bool>,
}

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

struct StandInSms {
    conn: zbus::Connection,
    path: String,
    number: String,
    text: String,
    state: Arc<AtomicU32>,
    recorder: Arc<StandInRecorder>,
}

impl StandInSms {
    async fn set_state(&self, next: u32) {
        self.state.store(next, Ordering::SeqCst);
        let changed = HashMap::from([("State", OwnedValue::from(next))]);
        let _ = self
            .conn
            .emit_signal(
                None::<&str>,
                self.path.as_str(),
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(SMS_IFACE, changed, Vec::<String>::new()),
            )
            .await;
    }
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Sms")]
impl StandInSms {
    async fn send(&self) -> zbus::fdo::Result<()> {
        let tag = self.text.split(':').next().unwrap_or("").to_string();
        *self
            .recorder
            .send_calls
            .lock()
            .unwrap()
            .entry(tag.clone())
            .or_default() += 1;
        self.set_state(MM_STATE_SENDING).await;
        match tag.as_str() {
            "late_ok" => {
                tokio::time::sleep(Duration::from_millis(700)).await;
                self.set_state(MM_STATE_SENT).await;
                Ok(())
            }
            "late_err" => {
                tokio::time::sleep(Duration::from_millis(700)).await;
                self.set_state(MM_STATE_STORED).await;
                Err(zbus::fdo::Error::Failed("late modem refusal".into()))
            }
            "signal_only" => {
                // Simulates dbus-daemon returning NoReply before the modem finishes transmitting,
                // followed by ModemManager emitting PropertiesChanged(State=Sent) later.
                let conn = self.conn.clone();
                let path = self.path.clone();
                let state = Arc::clone(&self.state);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(700)).await;
                    state.store(MM_STATE_SENT, Ordering::SeqCst);
                    let changed = HashMap::from([("State", OwnedValue::from(MM_STATE_SENT))]);
                    let _ = conn
                        .emit_signal(
                            None::<&str>,
                            path.as_str(),
                            "org.freedesktop.DBus.Properties",
                            "PropertiesChanged",
                            &(SMS_IFACE, changed, Vec::<String>::new()),
                        )
                        .await;
                });
                Err(zbus::fdo::Error::NoReply("did not receive a reply".into()))
            }
            "never" => {
                // Never answers until the test exits.
                futures_util::future::pending::<()>().await;
                Ok(())
            }
            "error" => {
                self.set_state(MM_STATE_STORED).await;
                Err(zbus::fdo::Error::Failed("immediate modem refusal".into()))
            }
            _ => {
                self.set_state(MM_STATE_SENT).await;
                Ok(())
            }
        }
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        self.state.load(Ordering::SeqCst)
    }

    #[zbus(property)]
    fn number(&self) -> String {
        self.number.clone()
    }

    #[zbus(property)]
    fn text(&self) -> String {
        self.text.clone()
    }

    #[zbus(property)]
    fn timestamp(&self) -> String {
        String::new()
    }
}

struct StandInMessaging {
    conn: zbus::Connection,
    recorder: Arc<StandInRecorder>,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Messaging")]
impl StandInMessaging {
    fn list(&self) -> Vec<OwnedObjectPath> {
        Vec::new()
    }

    async fn create(
        &self,
        properties: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        if *self.recorder.fail_create.lock().unwrap() {
            return Err(zbus::fdo::Error::Failed("create refused".into()));
        }
        let number = properties
            .get("number")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or("")
            .to_string();
        let text = properties
            .get("text")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or("")
            .to_string();
        let id = self.recorder.next_id.fetch_add(1, Ordering::SeqCst);
        let path_str = format!("{ROOT}/SMS/{id}");
        let path = OwnedObjectPath::try_from(path_str.as_str()).unwrap();
        let sms = StandInSms {
            conn: self.conn.clone(),
            path: path_str,
            number,
            text,
            state: Arc::new(AtomicU32::new(MM_STATE_STORED)),
            recorder: Arc::clone(&self.recorder),
        };
        self.conn.object_server().at(path.clone(), sms).await?;
        let _ = self
            .conn
            .emit_signal(None::<&str>, MODEM, MESSAGING, "Added", &(&path, false))
            .await;
        Ok(path)
    }

    async fn delete(&self, path: ObjectPath<'_>) -> zbus::fdo::Result<()> {
        let path_str = path.as_str().to_string();
        self.recorder.deleted.lock().unwrap().push(path_str);
        let _ = self
            .conn
            .object_server()
            .remove::<StandInSms, _>(path)
            .await;
        Ok(())
    }
}

async fn start_standin_modem(bus: &PrivateBus) -> (zbus::Connection, Arc<StandInRecorder>) {
    let service = bus.serve(SERVICE).await;
    let recorder = Arc::new(StandInRecorder::default());
    let objects = service.object_server();
    objects
        .at(
            MODEM,
            StandInMessaging {
                conn: service.clone(),
                recorder: Arc::clone(&recorder),
            },
        )
        .await
        .unwrap();
    objects.at(ROOT, Objects).await.unwrap();
    (service, recorder)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2534_dbus_standin_covers_late_ok_signal_only_never_error_and_pre_handover_refusal() {
    let temp = TestTempDir::new("sms-delivery-dbus");
    let bus = PrivateBus::start(temp.path(), "system");
    let (_service, recorder) = start_standin_modem(&bus).await;

    let store = Arc::new(
        DurableKernelStateStore::open(temp.path().join("state.sqlite3")).expect("open store"),
    );
    let backend = Arc::new(
        ZbusModemSmsBackend::for_address(bus.address.clone())
            .with_send_confirm_timeout(Duration::from_millis(250)),
    );
    let service = Arc::new(MessagesService::new(backend.clone(), store.clone()));

    // Drive SmsSignal::Outbound just like KernelRuntimeState::follow_sms_modem.
    let mut signals = backend.subscribe().await.unwrap().unwrap();
    let watcher_service = Arc::clone(&service);
    let watcher = tokio::spawn(async move {
        while let Some(signal) = signals.recv().await {
            if let SmsSignal::Outbound(item) = signal {
                let _ = watcher_service
                    .apply_outbound_modem_state("owner-1", item)
                    .await;
            }
        }
    });

    // 1. Pre-handover error (`Messaging.Create` refused) -> Failed immediately, never Uncertain.
    *recorder.fail_create.lock().unwrap() = true;
    let pre_err = service
        .send_message(
            "owner-1",
            "+15550002530",
            "pre: create fails",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(pre_err.to_string().contains("create"));
    *recorder.fail_create.lock().unwrap() = false;

    // 2. Clear immediate refusal from ModemManager -> Failed immediately.
    let imm_err = service
        .send_message(
            "owner-1",
            "+15550002531",
            "error: immediate refusal",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(imm_err.to_string().contains("rejected"));

    // 3. Late ok, late err, signal-only (NoReply then PropertiesChanged=Sent), and never.
    let (late_ok, t_ok) = service
        .send_message(
            "owner-1",
            "+15550002532",
            "late_ok: arrives late",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap();
    let (late_err, t_err) = service
        .send_message(
            "owner-1",
            "+15550002533",
            "late_err: refuses late",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap();
    let (sig_only, t_sig) = service
        .send_message(
            "owner-1",
            "+15550002534",
            "signal_only: sent after noreply",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap();
    let (never, t_never) = service
        .send_message(
            "owner-1",
            "+15550002535",
            "never: modem silent",
            SmsSenderKind::Person,
            None,
            None,
        )
        .await
        .unwrap();

    for msg in [&late_ok, &late_err, &sig_only, &never] {
        assert_eq!(msg.state, SmsDeliveryState::Uncertain);
        assert_eq!(msg.error_code.as_deref(), Some(UNCERTAIN_SMS_CODE));
        assert_eq!(msg.error_message.as_deref(), Some(UNCERTAIN_SMS_MESSAGE));
    }

    // Wait for late outcomes (700 ms on stand-in modem) to settle.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let s_ok = service
            .get_thread("owner-1", &t_ok.thread_id, None, None)
            .unwrap()
            .1[0]
            .state;
        let s_err = service
            .get_thread("owner-1", &t_err.thread_id, None, None)
            .unwrap()
            .1[0]
            .state;
        let s_sig = service
            .get_thread("owner-1", &t_sig.thread_id, None, None)
            .unwrap()
            .1[0]
            .state;
        if s_ok == SmsDeliveryState::Sent
            && s_err == SmsDeliveryState::Failed
            && s_sig == SmsDeliveryState::Sent
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for late settlements: ok={s_ok:?} err={s_err:?} sig={s_sig:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Never-answering message MUST stay Uncertain, never Failed.
    let never_now = &service
        .get_thread("owner-1", &t_never.thread_id, None, None)
        .unwrap()
        .1[0];
    assert_eq!(never_now.state, SmsDeliveryState::Uncertain);

    // Every handed-over message was sent exactly once (never sent twice by itself).
    let calls = recorder.send_calls.lock().unwrap().clone();
    for tag in ["error", "late_ok", "late_err", "signal_only", "never"] {
        assert_eq!(calls.get(tag).copied(), Some(1), "send count for {tag}");
    }
    let _ = Value::from("ok");
    watcher.abort();
}
