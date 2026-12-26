// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! ModemManager SMS backend over system D-Bus (`org.freedesktop.ModemManager1.Modem.Messaging`
//! and `org.freedesktop.ModemManager1.Sms`) plus an in-memory mock backend for tests.
use crate::error::DaemonError;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

pub type SmsFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, DaemonError>> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModemSmsStatus {
    pub sms_capable: bool,
    pub modem_name: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ModemSmsItem {
    pub dbus_path: String,
    pub number: String,
    pub text: String,
    /// `SMS_TIME_UNKNOWN` when the modem gives none.
    pub timestamp_ms: u64,
    pub received: bool,
}

/// The time of a text the modem gives no readable time for. Never "now": it may be months old.
pub const SMS_TIME_UNKNOWN: u64 = 0;

impl ModemSmsItem {
    /// A text that arrives at this moment: without a time from the modem, it came now.
    pub fn arrived_now(mut self) -> Self {
        if self.timestamp_ms == SMS_TIME_UNKNOWN {
            self.timestamp_ms = crate::session::unix_epoch_ms();
        }
        self
    }
}

impl std::fmt::Debug for ModemSmsItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModemSmsItem")
            .field("dbus_path", &self.dbus_path)
            .field("number", &"<redacted>")
            .field("text_len", &self.text.len())
            .field("timestamp_ms", &self.timestamp_ms)
            .field("received", &self.received)
            .finish()
    }
}

/// Modem-reported state of an outbound SMS object (`org.freedesktop.ModemManager1.Sms.State`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModemOutboundSmsState {
    /// `MM_SMS_STATE_SENDING (4)`: transmission in progress.
    Sending,
    /// `MM_SMS_STATE_SENT (5)`: confirmed transmitted.
    Sent,
    /// `MM_SMS_STATE_UNKNOWN (0)` or `MM_SMS_STATE_STORED (1)`: not sending and not sent.
    NotSent,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ModemOutboundSms {
    pub dbus_path: String,
    pub number: String,
    pub text: String,
    pub state: ModemOutboundSmsState,
}

impl std::fmt::Debug for ModemOutboundSms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModemOutboundSms")
            .field("dbus_path", &self.dbus_path)
            .field("number", &"<redacted>")
            .field("text_len", &self.text.len())
            .field("state", &self.state)
            .finish()
    }
}

/// Late outcome delivered when an in-flight `Sms.Send()` call answers after the initial wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LateSmsOutcome {
    Sent,
    Failed {
        code: String,
        message: String,
    },
    /// The D-Bus call itself ended without an answer (`NoReply` / disconnect); the modem may
    /// still finish sending and report `State = Sent` later via `PropertiesChanged` or lookup.
    StillUncertain,
}

/// Result of handing an outbound SMS to the modem.
pub enum SmsSendHandover {
    /// Confirmed transmitted by the modem; its modem slot is already cleaned up.
    Sent { modem_sms_path: String },
    /// Handed to the modem (`Sms.Send()` invoked), but no confirmation arrived in time or the
    /// bus connection dropped. The modem slot is kept for late reconciliation.
    Uncertain {
        modem_sms_path: Option<String>,
        follow_up: Option<tokio::sync::oneshot::Receiver<LateSmsOutcome>>,
    },
}

/// Callback invoked once the modem created the outbound SMS object and is about to transmit it.
pub type OnSmsHandover = Box<dyn FnOnce(String) + Send>;

/// What a followed modem says by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmsSignal {
    Received(ModemSmsItem),
    /// An outbound SMS object on the modem reported a state change.
    Outbound(ModemOutboundSms),
    /// The modem came, went or changed its state: its status and its waiting texts count again.
    Modem,
}

pub trait SmsBackend: Send + Sync {
    /// Non-blocking hint for whether this backend is known to have cellular SMS hardware.
    fn sms_capable_hint(&self) -> bool {
        false
    }
    fn status(&self) -> SmsFuture<'_, ModemSmsStatus>;
    fn list_received(&self) -> SmsFuture<'_, Vec<ModemSmsItem>>;
    fn send_sms(
        &self,
        number: &str,
        text: &str,
        on_handover: Option<OnSmsHandover>,
    ) -> SmsFuture<'_, SmsSendHandover>;
    /// Looks up an outbound SMS object still held by the modem by its `dbus_path`.
    /// Returns `Ok(None)` when the object is no longer present or is an inbound SMS.
    fn inspect_outbound_sms(&self, _dbus_path: &str) -> SmsFuture<'_, Option<ModemOutboundSms>> {
        Box::pin(async { Ok(None) })
    }
    fn delete_sms(&self, dbus_path: &str) -> SmsFuture<'_, ()>;
    /// The signals of this machine's modem, also of one that is not there yet. `None` on a machine
    /// that has nothing to follow. The stream ends when what it follows hangs up.
    fn subscribe(&self) -> SmsFuture<'_, Option<mpsc::Receiver<SmsSignal>>>;
}

/// Non-modem fallback used on machines without ModemManager or on non-Linux hosts.
#[derive(Debug, Default)]
pub struct UnsupportedSmsBackend;

impl SmsBackend for UnsupportedSmsBackend {
    fn status(&self) -> SmsFuture<'_, ModemSmsStatus> {
        Box::pin(async {
            Ok(ModemSmsStatus {
                sms_capable: false,
                modem_name: None,
            })
        })
    }

    fn list_received(&self) -> SmsFuture<'_, Vec<ModemSmsItem>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn send_sms(
        &self,
        _number: &str,
        _text: &str,
        _on_handover: Option<OnSmsHandover>,
    ) -> SmsFuture<'_, SmsSendHandover> {
        Box::pin(async {
            Err(super::refuse(
                "messages_unavailable",
                "This machine has no cellular modem for SMS.",
                false,
            ))
        })
    }

    fn delete_sms(&self, _dbus_path: &str) -> SmsFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn subscribe(&self) -> SmsFuture<'_, Option<mpsc::Receiver<SmsSignal>>> {
        Box::pin(async { Ok(None) })
    }
}

/// Deterministic in-memory SMS backend for unit and integration tests.
#[derive(Default)]
pub struct MockSmsBackend {
    inner: Arc<Mutex<MockSmsState>>,
}

#[derive(Default)]
struct MockSmsState {
    sms_capable: bool,
    modem_name: Option<String>,
    next_id: u64,
    modem_slots: BTreeMap<String, ModemSmsItem>,
    outbound_slots: BTreeMap<String, ModemOutboundSms>,
    deleted_paths: Vec<String>,
    sent: Vec<(String, String, String)>,
    fail_next_send: Option<String>,
    uncertain_next_send: Option<Option<tokio::sync::oneshot::Receiver<LateSmsOutcome>>>,
    signals_tx: Option<mpsc::Sender<SmsSignal>>,
    silence: Option<std::time::Duration>,
}

impl MockSmsBackend {
    pub fn capable(modem_name: impl Into<String>) -> Self {
        let state = MockSmsState {
            sms_capable: true,
            modem_name: Some(modem_name.into()),
            ..Default::default()
        };
        Self {
            inner: Arc::new(Mutex::new(state)),
        }
    }

    pub fn incapable() -> Self {
        Self::default()
    }

    pub fn fail_next_send(&self, reason: impl Into<String>) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fail_next_send = Some(reason.into());
    }

    /// Causes the next `send_sms` to hand over to the modem and return `Uncertain`, keeping its
    /// outbound slot in `Sending` state until updated or deleted.
    pub fn uncertain_next_send(
        &self,
        follow_up: Option<tokio::sync::oneshot::Receiver<LateSmsOutcome>>,
    ) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .uncertain_next_send = Some(follow_up);
    }

    /// Updates a mock outbound slot's modem state and emits `SmsSignal::Outbound` if subscribed.
    pub fn set_outbound_state(&self, dbus_path: &str, state: ModemOutboundSmsState) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(slot) = guard.outbound_slots.get_mut(dbus_path) {
            slot.state = state;
            let updated = slot.clone();
            if let Some(tx) = guard.signals_tx.as_ref() {
                let _ = tx.try_send(SmsSignal::Outbound(updated));
            }
        }
    }

    /// Drops every outbound slot from the mock modem, simulating a ModemManager restart.
    pub fn clear_outbound_slots(&self) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .outbound_slots
            .clear();
    }

    /// Leaves each question about the modem open, for this long or until the modem answers again.
    pub fn set_silence(&self, silence: Option<std::time::Duration>) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .silence = silence;
    }

    pub fn push_incoming(&self, number: &str, text: &str, timestamp_ms: u64) -> ModemSmsItem {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.next_id += 1;
        let path = format!("/org/freedesktop/ModemManager1/SMS/{}", guard.next_id);
        let item = ModemSmsItem {
            dbus_path: path.clone(),
            number: number.to_string(),
            text: text.to_string(),
            timestamp_ms,
            received: true,
        };
        guard.modem_slots.insert(path, item.clone());
        if let Some(tx) = guard.signals_tx.as_ref() {
            let _ = tx.try_send(SmsSignal::Received(item.clone()));
        }
        item
    }

    pub fn deleted_paths(&self) -> Vec<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .deleted_paths
            .clone()
    }

    pub fn modem_slot_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .modem_slots
            .len()
    }

    pub fn sent_messages(&self) -> Vec<(String, String, String)> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sent
            .clone()
    }
}

impl SmsBackend for MockSmsBackend {
    fn sms_capable_hint(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sms_capable
    }

    fn status(&self) -> SmsFuture<'_, ModemSmsStatus> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let asked = std::time::Instant::now();
            loop {
                {
                    let guard = inner
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    match guard.silence {
                        None => {
                            return Ok(ModemSmsStatus {
                                sms_capable: guard.sms_capable,
                                modem_name: guard.modem_name.clone(),
                            })
                        }
                        Some(silence) if asked.elapsed() >= silence => {
                            return Err(super::modem_silence())
                        }
                        Some(_) => {}
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
    }

    fn list_received(&self) -> SmsFuture<'_, Vec<ModemSmsItem>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let guard = inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(guard.modem_slots.values().cloned().collect())
        })
    }

    fn send_sms(
        &self,
        number: &str,
        text: &str,
        on_handover: Option<OnSmsHandover>,
    ) -> SmsFuture<'_, SmsSendHandover> {
        let inner = Arc::clone(&self.inner);
        let number = number.to_string();
        let text = text.to_string();
        Box::pin(async move {
            let mut guard = inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !guard.sms_capable {
                return Err(super::refuse(
                    "messages_unavailable",
                    "This machine has no cellular modem for SMS.",
                    false,
                ));
            }
            if let Some(reason) = guard.fail_next_send.take() {
                return Err(super::refuse("messages_send_failed", reason, true));
            }
            guard.next_id += 1;
            let path = format!("/org/freedesktop/ModemManager1/SMS/{}", guard.next_id);
            guard
                .sent
                .push((path.clone(), number.clone(), text.clone()));
            if let Some(follow_up) = guard.uncertain_next_send.take() {
                guard.outbound_slots.insert(
                    path.clone(),
                    ModemOutboundSms {
                        dbus_path: path.clone(),
                        number,
                        text,
                        state: ModemOutboundSmsState::Sending,
                    },
                );
                drop(guard);
                if let Some(cb) = on_handover {
                    cb(path.clone());
                }
                return Ok(SmsSendHandover::Uncertain {
                    modem_sms_path: Some(path),
                    follow_up,
                });
            }
            drop(guard);
            if let Some(cb) = on_handover {
                cb(path.clone());
            }
            Ok(SmsSendHandover::Sent {
                modem_sms_path: path,
            })
        })
    }

    fn inspect_outbound_sms(&self, dbus_path: &str) -> SmsFuture<'_, Option<ModemOutboundSms>> {
        let inner = Arc::clone(&self.inner);
        let path = dbus_path.to_string();
        Box::pin(async move {
            let guard = inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(guard.outbound_slots.get(&path).cloned())
        })
    }

    fn delete_sms(&self, dbus_path: &str) -> SmsFuture<'_, ()> {
        let inner = Arc::clone(&self.inner);
        let path = dbus_path.to_string();
        Box::pin(async move {
            let mut guard = inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.modem_slots.remove(&path);
            guard.outbound_slots.remove(&path);
            guard.deleted_paths.push(path);
            Ok(())
        })
    }

    fn subscribe(&self) -> SmsFuture<'_, Option<mpsc::Receiver<SmsSignal>>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let (tx, rx) = mpsc::channel(64);
            inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .signals_tx = Some(tx);
            Ok(Some(rx))
        })
    }
}

#[cfg(target_os = "linux")]
pub mod linux_dbus {
    use super::*;
    use futures_util::StreamExt as _;
    use std::collections::HashMap;
    use std::time::Duration;
    use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
    use zbus::{Connection, MatchRule, MessageStream};

    const MODEM_MANAGER_SERVICE: &str = "org.freedesktop.ModemManager1";
    const MODEM_IFACE: &str = "org.freedesktop.ModemManager1.Modem";
    const MESSAGING_IFACE: &str = "org.freedesktop.ModemManager1.Modem.Messaging";
    const SMS_IFACE: &str = "org.freedesktop.ModemManager1.Sms";
    const OBJECT_MANAGER_IFACE: &str = "org.freedesktop.DBus.ObjectManager";
    const MODEM_PATH_PREFIX: &str = "/org/freedesktop/ModemManager1/Modem/";
    const SMS_STATE_UNKNOWN: u32 = 0;
    const SMS_STATE_STORED: u32 = 1;
    const SMS_STATE_RECEIVED: u32 = 3;
    const SMS_STATE_SENDING: u32 = 4;
    const SMS_STATE_SENT: u32 = 5;
    const DBUS_TIMEOUT: Duration = Duration::from_secs(20);
    /// A modem that has just started may not have the times of its stored texts yet.
    const ASK_TIME_AGAIN_AFTER: Duration = Duration::from_secs(2);

    type Properties = HashMap<String, OwnedValue>;
    type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

    #[zbus::proxy(
        interface = "org.freedesktop.DBus.ObjectManager",
        default_service = "org.freedesktop.ModemManager1",
        default_path = "/org/freedesktop/ModemManager1"
    )]
    trait ModemObjects {
        /// Asked again when ModemManager stops, which must not start it.
        #[zbus(no_autostart)]
        fn get_managed_objects(&self) -> zbus::Result<ManagedObjects>;
    }

    #[zbus::proxy(
        interface = "org.freedesktop.ModemManager1.Modem.Messaging",
        default_service = "org.freedesktop.ModemManager1"
    )]
    trait ModemMessaging {
        fn list(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
        fn create(&self, properties: HashMap<&str, Value<'_>>) -> zbus::Result<OwnedObjectPath>;
        fn delete(&self, path: &ObjectPath<'_>) -> zbus::Result<()>;
    }

    #[zbus::proxy(
        interface = "org.freedesktop.ModemManager1.Sms",
        default_service = "org.freedesktop.ModemManager1"
    )]
    trait ModemSms {
        fn send(&self) -> zbus::Result<()>;
        #[zbus(property)]
        fn state(&self) -> zbus::Result<u32>;
        #[zbus(property)]
        fn number(&self) -> zbus::Result<String>;
        #[zbus(property)]
        fn text(&self) -> zbus::Result<String>;
        #[zbus(property)]
        fn timestamp(&self) -> zbus::Result<String>;
    }

    #[derive(Debug, Default)]
    pub struct ZbusModemSmsBackend {
        system_bus: tokio::sync::Mutex<Option<Connection>>,
        #[cfg(all(any(test, feature = "test-support"), not(chariox_device_unsupported)))]
        address: Option<String>,
        #[cfg(all(test, not(chariox_device_unsupported)))]
        send_confirm_timeout: Option<Duration>,
        #[cfg(all(any(test, feature = "test-support"), not(chariox_device_unsupported)))]
        connect_count: std::sync::atomic::AtomicU64,
    }

    impl ZbusModemSmsBackend {
        #[cfg(all(any(test, feature = "test-support"), not(chariox_device_unsupported)))]
        pub fn for_address(address: impl Into<String>) -> Self {
            Self {
                system_bus: tokio::sync::Mutex::new(None),
                address: Some(address.into()),
                #[cfg(all(test, not(chariox_device_unsupported)))]
                send_confirm_timeout: None,
                connect_count: std::sync::atomic::AtomicU64::new(0),
            }
        }

        #[cfg(all(test, not(chariox_device_unsupported)))]
        pub fn with_send_confirm_timeout(mut self, timeout: Duration) -> Self {
            self.send_confirm_timeout = Some(timeout);
            self
        }

        fn send_confirm_timeout(&self) -> Duration {
            #[cfg(all(test, not(chariox_device_unsupported)))]
            if let Some(timeout) = self.send_confirm_timeout {
                return timeout;
            }
            DBUS_TIMEOUT
        }

        #[cfg(all(any(test, feature = "test-support"), not(chariox_device_unsupported)))]
        pub fn connect_count(&self) -> u64 {
            self.connect_count
                .load(std::sync::atomic::Ordering::Relaxed)
        }

        #[cfg(all(any(test, feature = "test-support"), not(chariox_device_unsupported)))]
        pub async fn close_cached_for_test(&self) {
            let guard = self.system_bus.lock().await;
            if let Some(conn) = guard.as_ref() {
                let _ = conn.clone().close().await;
            }
        }

        async fn connect_fresh(&self) -> Result<Connection, DaemonError> {
            let connect = async {
                #[cfg(all(any(test, feature = "test-support"), not(chariox_device_unsupported)))]
                if let Some(address) = self.address.as_deref() {
                    return zbus::connection::Builder::address(address)?.build().await;
                }
                Connection::system().await
            };
            tokio::time::timeout(DBUS_TIMEOUT, connect)
                .await
                .map_err(|_| {
                    super::super::refuse(
                        "messages_modem_timeout",
                        "Timed out connecting to phone messaging on this machine.",
                        true,
                    )
                })?
                .map_err(|_| {
                    super::super::refuse(
                        "messages_unavailable",
                        "Phone messaging is unavailable on this machine.",
                        false,
                    )
                })
        }

        async fn system_bus(&self) -> Result<Connection, DaemonError> {
            let mut guard = self.system_bus.lock().await;
            if let Some(existing) = guard.as_ref().filter(|conn| !conn.is_closed()) {
                return Ok(existing.clone());
            }
            let conn = self.connect_fresh().await?;
            #[cfg(all(any(test, feature = "test-support"), not(chariox_device_unsupported)))]
            self.connect_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            *guard = Some(conn.clone());
            Ok(conn)
        }

        async fn find_messaging_modem(
            bus: &Connection,
        ) -> Result<Option<(OwnedObjectPath, Option<String>)>, DaemonError> {
            let proxy = ModemObjectsProxy::new(bus).await.map_err(|_| {
                super::super::refuse(
                    "messages_unavailable",
                    "Phone messaging is unavailable on this machine.",
                    false,
                )
            })?;
            let objects =
                match tokio::time::timeout(DBUS_TIMEOUT, proxy.get_managed_objects()).await {
                    Ok(Ok(objects)) => objects,
                    Ok(Err(error)) if !unanswered(&error) => return Ok(None),
                    // A modem service that is busy starting has not said that there is no modem.
                    _ => return Err(super::super::modem_silence()),
                };
            for (path, ifaces) in objects {
                if !ifaces.contains_key(MESSAGING_IFACE) {
                    continue;
                }
                let modem_name = ifaces.get(MODEM_IFACE).and_then(|props| {
                    let manufacturer = props
                        .get("Manufacturer")
                        .and_then(|v| <&str>::try_from(v).ok())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let model = props
                        .get("Model")
                        .and_then(|v| <&str>::try_from(v).ok())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    match (manufacturer, model) {
                        (Some(m), Some(d)) => Some(format!("{m} {d}")),
                        (Some(m), None) => Some(m.to_string()),
                        (None, Some(d)) => Some(d.to_string()),
                        (None, None) => None,
                    }
                });
                return Ok(Some((path, modem_name)));
            }
            Ok(None)
        }

        fn outbound_state_of(state: u32) -> Option<ModemOutboundSmsState> {
            match state {
                SMS_STATE_SENDING => Some(ModemOutboundSmsState::Sending),
                SMS_STATE_SENT => Some(ModemOutboundSmsState::Sent),
                SMS_STATE_UNKNOWN | SMS_STATE_STORED => Some(ModemOutboundSmsState::NotSent),
                _ => None,
            }
        }

        async fn read_sms_signal(
            bus: &Connection,
            path: OwnedObjectPath,
            arrived: bool,
        ) -> Option<SmsSignal> {
            let proxy = ModemSmsProxy::builder(bus)
                .path(path.clone())
                .ok()?
                .build()
                .await
                .ok()?;
            let state = tokio::time::timeout(DBUS_TIMEOUT, proxy.state())
                .await
                .ok()?
                .ok()?;
            if state == SMS_STATE_RECEIVED {
                let number = tokio::time::timeout(DBUS_TIMEOUT, proxy.number())
                    .await
                    .ok()?
                    .ok()?;
                let text = tokio::time::timeout(DBUS_TIMEOUT, proxy.text())
                    .await
                    .ok()?
                    .ok()?;
                let timestamp_ms = Self::sms_time_ms(&proxy).await;
                let item = ModemSmsItem {
                    dbus_path: path.as_str().to_string(),
                    number,
                    text,
                    timestamp_ms,
                    received: true,
                };
                return Some(SmsSignal::Received(if arrived {
                    item.arrived_now()
                } else {
                    item
                }));
            }
            if !arrived {
                return None;
            }
            let outbound_state = Self::outbound_state_of(state)?;
            let number = tokio::time::timeout(DBUS_TIMEOUT, proxy.number())
                .await
                .ok()?
                .ok()?;
            let text = tokio::time::timeout(DBUS_TIMEOUT, proxy.text())
                .await
                .ok()?
                .ok()?;
            Some(SmsSignal::Outbound(ModemOutboundSms {
                dbus_path: path.as_str().to_string(),
                number,
                text,
                state: outbound_state,
            }))
        }

        async fn read_sms_item(bus: &Connection, path: OwnedObjectPath) -> Option<ModemSmsItem> {
            let proxy = ModemSmsProxy::builder(bus)
                .path(path.clone())
                .ok()?
                .build()
                .await
                .ok()?;
            let state = tokio::time::timeout(DBUS_TIMEOUT, proxy.state())
                .await
                .ok()?
                .ok()?;
            let received = state == SMS_STATE_RECEIVED;
            if !received {
                return None;
            }
            let number = tokio::time::timeout(DBUS_TIMEOUT, proxy.number())
                .await
                .ok()?
                .ok()?;
            let text = tokio::time::timeout(DBUS_TIMEOUT, proxy.text())
                .await
                .ok()?
                .ok()?;
            let timestamp_ms = Self::sms_time_ms(&proxy).await;
            Some(ModemSmsItem {
                dbus_path: path.as_str().to_string(),
                number,
                text,
                timestamp_ms,
                received,
            })
        }

        async fn sms_time_ms(proxy: &ModemSmsProxy<'_>) -> u64 {
            tokio::time::timeout(DBUS_TIMEOUT, proxy.timestamp())
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|raw| parse_modem_timestamp_ms(&raw))
                .unwrap_or(SMS_TIME_UNKNOWN)
        }

        /// Asks once more for the times the modem did not give.
        async fn ask_times_again(bus: &Connection, items: &mut [ModemSmsItem]) {
            if items.iter().all(|i| i.timestamp_ms != SMS_TIME_UNKNOWN) {
                return;
            }
            tokio::time::sleep(ASK_TIME_AGAIN_AFTER).await;
            for item in items
                .iter_mut()
                .filter(|i| i.timestamp_ms == SMS_TIME_UNKNOWN)
            {
                let Ok(builder) = ModemSmsProxy::builder(bus).path(item.dbus_path.as_str()) else {
                    continue;
                };
                if let Ok(proxy) = builder.build().await {
                    item.timestamp_ms = Self::sms_time_ms(&proxy).await;
                }
            }
        }
    }

    /// Whether a call ended without an answer, unlike one the bus or ModemManager refused.
    fn unanswered(error: &zbus::Error) -> bool {
        match error {
            zbus::Error::InputOutput(_) => true,
            zbus::Error::MethodError(name, ..) => matches!(
                name.as_str(),
                "org.freedesktop.DBus.Error.NoReply"
                    | "org.freedesktop.DBus.Error.Timeout"
                    | "org.freedesktop.DBus.Error.TimedOut"
                    | "org.freedesktop.DBus.Error.Disconnected"
            ),
            _ => false,
        }
    }

    fn signals_from<'m>(
        sender: &'static str,
        interface: &'static str,
    ) -> zbus::Result<zbus::match_rule::Builder<'m>> {
        MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(sender)?
            .interface(interface)
    }

    /// Every signal that a text is there or that the modem is not what it was. ModemManager's own
    /// start and stop are among them, so the matches outlive a restart.
    fn followed() -> zbus::Result<[MatchRule<'static>; 5]> {
        let properties = "org.freedesktop.DBus.Properties";
        Ok([
            signals_from(MODEM_MANAGER_SERVICE, MESSAGING_IFACE)?
                .member("Added")?
                .build(),
            // Added may arrive while a multipart SMS is still being assembled.
            signals_from(MODEM_MANAGER_SERVICE, properties)?
                .member("PropertiesChanged")?
                .arg(0, SMS_IFACE)?
                .build(),
            signals_from(MODEM_MANAGER_SERVICE, MODEM_IFACE)?
                .member("StateChanged")?
                .build(),
            signals_from(MODEM_MANAGER_SERVICE, OBJECT_MANAGER_IFACE)?.build(),
            signals_from("org.freedesktop.DBus", "org.freedesktop.DBus")?
                .member("NameOwnerChanged")?
                .arg(0, MODEM_MANAGER_SERVICE)?
                .build(),
        ])
    }

    enum Told {
        Text {
            path: OwnedObjectPath,
            /// Received from the network or completed just now, not found stored.
            arrived: bool,
        },
        Modem,
        Nothing,
    }

    fn told(message: &zbus::Message) -> Told {
        let header = message.header();
        let body = message.body();
        match header.member().map(|member| member.as_str()) {
            Some("Added") => match body.deserialize::<(OwnedObjectPath, bool)>() {
                Ok((path, true)) => Told::Text {
                    path,
                    arrived: true,
                },
                _ => Told::Nothing,
            },
            Some("PropertiesChanged") => match header.path() {
                Some(path) => Told::Text {
                    path: OwnedObjectPath::from(path.clone()),
                    arrived: body
                        .deserialize::<(String, Properties, Vec<String>)>()
                        .is_ok_and(|(_, changed, _)| changed.contains_key("State")),
                },
                None => Told::Nothing,
            },
            // Texts, calls and data connections are objects too, and come and go all the time.
            Some("InterfacesAdded") => {
                type Added<'m> = (
                    ObjectPath<'m>,
                    HashMap<&'m str, HashMap<&'m str, Value<'m>>>,
                );
                match body.deserialize::<Added<'_>>() {
                    Ok((path, _)) if !path.starts_with(MODEM_PATH_PREFIX) => Told::Nothing,
                    _ => Told::Modem,
                }
            }
            Some("InterfacesRemoved") => match body.deserialize::<(ObjectPath<'_>, Vec<&str>)>() {
                Ok((path, _)) if !path.starts_with(MODEM_PATH_PREFIX) => Told::Nothing,
                _ => Told::Modem,
            },
            _ => Told::Modem,
        }
    }

    /// ModemManager writes ISO 8601 with the shortest offset, `+01` for a whole hour, which
    /// RFC 3339 does not allow.
    fn parse_modem_timestamp_ms(raw: &str) -> Option<u64> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        chrono::DateTime::parse_from_rfc3339(trimmed)
            .or_else(|_| chrono::DateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S%.f%#z"))
            .ok()
            .and_then(|dt| u64::try_from(dt.timestamp_millis()).ok())
    }

    impl SmsBackend for ZbusModemSmsBackend {
        fn status(&self) -> SmsFuture<'_, ModemSmsStatus> {
            Box::pin(async {
                let Ok(bus) = self.system_bus().await else {
                    return Ok(ModemSmsStatus {
                        sms_capable: false,
                        modem_name: None,
                    });
                };
                match Self::find_messaging_modem(&bus).await? {
                    Some((_, modem_name)) => Ok(ModemSmsStatus {
                        sms_capable: true,
                        modem_name,
                    }),
                    None => Ok(ModemSmsStatus {
                        sms_capable: false,
                        modem_name: None,
                    }),
                }
            })
        }

        fn list_received(&self) -> SmsFuture<'_, Vec<ModemSmsItem>> {
            Box::pin(async {
                let Ok(bus) = self.system_bus().await else {
                    return Ok(Vec::new());
                };
                let Some((modem_path, _)) = Self::find_messaging_modem(&bus).await? else {
                    return Ok(Vec::new());
                };
                let messaging = ModemMessagingProxy::builder(&bus)
                    .path(modem_path)
                    .map_err(|_| {
                        super::super::refuse(
                            "messages_modem_error",
                            "Failed to address cellular modem for SMS.",
                            true,
                        )
                    })?
                    .build()
                    .await
                    .map_err(|_| {
                        super::super::refuse(
                            "messages_modem_error",
                            "Failed to open cellular modem SMS interface.",
                            true,
                        )
                    })?;
                let paths = tokio::time::timeout(DBUS_TIMEOUT, messaging.list())
                    .await
                    .map_err(|_| {
                        super::super::refuse(
                            "messages_modem_timeout",
                            "Timed out listing SMS messages from the modem.",
                            true,
                        )
                    })?
                    .map_err(|_| {
                        super::super::refuse(
                            "messages_modem_error",
                            "Could not list SMS messages from the modem.",
                            true,
                        )
                    })?;
                let mut items = Vec::new();
                for path in paths {
                    if let Some(item) = Self::read_sms_item(&bus, path).await {
                        items.push(item);
                    }
                }
                Self::ask_times_again(&bus, &mut items).await;
                Ok(items)
            })
        }

        fn send_sms(
            &self,
            number: &str,
            text: &str,
            on_handover: Option<OnSmsHandover>,
        ) -> SmsFuture<'_, SmsSendHandover> {
            let number = number.to_string();
            let text = text.to_string();
            let confirm_timeout = self.send_confirm_timeout();
            Box::pin(async move {
                let bus = self.system_bus().await?;
                let Some((modem_path, _)) = Self::find_messaging_modem(&bus).await? else {
                    return Err(super::super::refuse(
                        "messages_unavailable",
                        "This machine has no cellular modem for SMS.",
                        false,
                    ));
                };
                let messaging = ModemMessagingProxy::builder(&bus)
                    .path(modem_path.clone())
                    .map_err(|_| {
                        super::super::refuse(
                            "messages_modem_error",
                            "Failed to address cellular modem for SMS.",
                            true,
                        )
                    })?
                    .build()
                    .await
                    .map_err(|_| {
                        super::super::refuse(
                            "messages_modem_error",
                            "Failed to open cellular modem SMS interface.",
                            true,
                        )
                    })?;
                let mut props: HashMap<&str, Value<'_>> = HashMap::new();
                props.insert("number", Value::from(number.as_str()));
                props.insert("text", Value::from(text.as_str()));
                let sms_path = tokio::time::timeout(DBUS_TIMEOUT, messaging.create(props))
                    .await
                    .map_err(|_| {
                        super::super::refuse(
                            "messages_send_timeout",
                            "Timed out creating outbound SMS on the modem.",
                            true,
                        )
                    })?
                    .map_err(|_| {
                        super::super::refuse(
                            "messages_send_failed",
                            "The modem could not create the outbound SMS.",
                            true,
                        )
                    })?;
                let sms = match ModemSmsProxy::builder(&bus).path(sms_path.clone()) {
                    Ok(builder) => match builder.build().await {
                        Ok(proxy) => proxy,
                        Err(_) => {
                            let _ = tokio::time::timeout(
                                Duration::from_secs(5),
                                messaging.delete(&sms_path.as_ref()),
                            )
                            .await;
                            return Err(super::super::refuse(
                                "messages_send_failed",
                                "Failed to open outbound SMS object.",
                                true,
                            ));
                        }
                    },
                    Err(_) => {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(5),
                            messaging.delete(&sms_path.as_ref()),
                        )
                        .await;
                        return Err(super::super::refuse(
                            "messages_send_failed",
                            "Failed to open outbound SMS object.",
                            true,
                        ));
                    }
                };

                let sms_path_str = sms_path.as_str().to_string();
                if let Some(cb) = on_handover {
                    cb(sms_path_str.clone());
                }

                // Keep `sms.send()` running past the initial wait so a late answer from
                // ModemManager (e.g. 25 s) still resolves the message instead of failing it.
                let (tx, mut rx) = tokio::sync::oneshot::channel::<LateSmsOutcome>();
                tokio::spawn(async move {
                    let outcome = match sms.send().await {
                        Ok(()) => LateSmsOutcome::Sent,
                        Err(error) if unanswered(&error) => LateSmsOutcome::StillUncertain,
                        Err(_) => LateSmsOutcome::Failed {
                            code: "messages_send_failed".to_string(),
                            message: "The cellular network rejected or could not send the SMS."
                                .to_string(),
                        },
                    };
                    let _ = tx.send(outcome);
                });

                match tokio::time::timeout(confirm_timeout, &mut rx).await {
                    Ok(Ok(LateSmsOutcome::Sent)) => {
                        // Clean up the outbound modem slot after transmission so SIM/ME storage stays free.
                        let _ = tokio::time::timeout(
                            Duration::from_secs(5),
                            messaging.delete(&sms_path.as_ref()),
                        )
                        .await;
                        Ok(SmsSendHandover::Sent {
                            modem_sms_path: sms_path_str,
                        })
                    }
                    Ok(Ok(LateSmsOutcome::Failed { code, message })) => {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(5),
                            messaging.delete(&sms_path.as_ref()),
                        )
                        .await;
                        Err(super::super::refuse(&code, message, true))
                    }
                    Ok(Ok(LateSmsOutcome::StillUncertain)) | Ok(Err(_)) => {
                        Ok(SmsSendHandover::Uncertain {
                            modem_sms_path: Some(sms_path_str),
                            follow_up: None,
                        })
                    }
                    Err(_) => Ok(SmsSendHandover::Uncertain {
                        modem_sms_path: Some(sms_path_str),
                        follow_up: Some(rx),
                    }),
                }
            })
        }

        fn inspect_outbound_sms(&self, dbus_path: &str) -> SmsFuture<'_, Option<ModemOutboundSms>> {
            let dbus_path = dbus_path.to_string();
            Box::pin(async move {
                let bus = self.system_bus().await?;
                let Some(_) = Self::find_messaging_modem(&bus).await? else {
                    return Ok(None);
                };
                let Ok(target) = ObjectPath::try_from(dbus_path.as_str()) else {
                    return Ok(None);
                };
                let Ok(builder) = ModemSmsProxy::builder(&bus).path(target) else {
                    return Ok(None);
                };
                let proxy = match builder.build().await {
                    Ok(proxy) => proxy,
                    Err(error) if unanswered(&error) => return Err(super::super::modem_silence()),
                    Err(_) => return Ok(None),
                };
                let state = match tokio::time::timeout(DBUS_TIMEOUT, proxy.state()).await {
                    Ok(Ok(state)) => state,
                    Ok(Err(error)) if !unanswered(&error) => return Ok(None),
                    _ => return Err(super::super::modem_silence()),
                };
                let Some(outbound_state) = Self::outbound_state_of(state) else {
                    return Ok(None);
                };
                let number = match tokio::time::timeout(DBUS_TIMEOUT, proxy.number()).await {
                    Ok(Ok(number)) => number,
                    Ok(Err(error)) if !unanswered(&error) => return Ok(None),
                    _ => return Err(super::super::modem_silence()),
                };
                let text = match tokio::time::timeout(DBUS_TIMEOUT, proxy.text()).await {
                    Ok(Ok(text)) => text,
                    Ok(Err(error)) if !unanswered(&error) => return Ok(None),
                    _ => return Err(super::super::modem_silence()),
                };
                Ok(Some(ModemOutboundSms {
                    dbus_path,
                    number,
                    text,
                    state: outbound_state,
                }))
            })
        }

        fn delete_sms(&self, dbus_path: &str) -> SmsFuture<'_, ()> {
            let dbus_path = dbus_path.to_string();
            Box::pin(async move {
                let Ok(bus) = self.system_bus().await else {
                    return Ok(());
                };
                let Some((modem_path, _)) = Self::find_messaging_modem(&bus).await? else {
                    return Ok(());
                };
                let Ok(target) = ObjectPath::try_from(dbus_path.as_str()) else {
                    return Ok(());
                };
                let Ok(builder) = ModemMessagingProxy::builder(&bus).path(modem_path) else {
                    return Ok(());
                };
                let Ok(messaging) = builder.build().await else {
                    return Ok(());
                };
                let _ = tokio::time::timeout(DBUS_TIMEOUT, messaging.delete(&target)).await;
                Ok(())
            })
        }

        fn subscribe(&self) -> SmsFuture<'_, Option<mpsc::Receiver<SmsSignal>>> {
            Box::pin(async {
                // A full incoming stream must not block replies to SMS requests.
                let Ok(bus) = self.connect_fresh().await else {
                    return Ok(None);
                };
                let Ok(rules) = followed() else {
                    return Ok(None);
                };
                // Subscribe before the startup scan so buffered partials also complete, and a modem
                // that gets ready meanwhile is not missed.
                let mut streams = Vec::with_capacity(rules.len());
                for rule in rules {
                    let Ok(stream) = MessageStream::for_match_rule(rule, &bus, Some(64)).await
                    else {
                        return Ok(None);
                    };
                    streams.push(stream);
                }
                let mut stream = futures_util::stream::select_all(streams);
                let (tx, rx) = mpsc::channel(64);
                tokio::spawn(async move {
                    while let Some(Ok(message)) = stream.next().await {
                        let signal = match told(&message) {
                            Told::Text { path, arrived } => {
                                match Self::read_sms_signal(&bus, path, arrived).await {
                                    Some(signal) => signal,
                                    None => continue,
                                }
                            }
                            Told::Modem => SmsSignal::Modem,
                            Told::Nothing => continue,
                        };
                        if tx.send(signal).await.is_err() {
                            break;
                        }
                    }
                });
                Ok(Some(rx))
            })
        }
    }
}

pub fn default_sms_backend() -> Arc<dyn SmsBackend> {
    sms_backend_for(&crate::device_interface::DeviceRegistry::of_this_machine())
}

/// SMS on this machine: a device pack's `sms` program when one declares it, else ModemManager on Linux.
pub fn sms_backend_for(devices: &crate::device_interface::DeviceRegistry) -> Arc<dyn SmsBackend> {
    #[cfg(unix)]
    if let Some(socket) = devices.socket(crate::device_interface::Service::Sms) {
        return Arc::new(crate::device_interface::SocketSmsBackend::new(
            crate::device_interface::PackClient::new(crate::device_interface::Service::Sms, socket),
        ));
    }
    let _ = devices;
    #[cfg(target_os = "linux")]
    {
        Arc::new(linux_dbus::ZbusModemSmsBackend::default())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Arc::new(UnsupportedSmsBackend)
    }
}

#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod row1435_tests {
    use super::linux_dbus::ZbusModemSmsBackend;
    use super::SmsBackend;
    use crate::device_shared::test_bus::PrivateBus;
    use crate::test_support::TestTempDir;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row1435_zbus_sms_backend_reuses_cached_system_bus_and_reconnects_after_close() {
        let temp = TestTempDir::new("sms-bus-reuse");
        let bus = PrivateBus::start(temp.path(), "system");
        let backend = ZbusModemSmsBackend::for_address(bus.address.clone());

        for _ in 0..4 {
            let _ = backend.status().await.unwrap();
            let _ = backend.list_received().await.unwrap();
        }
        assert_eq!(
            backend.connect_count(),
            1,
            "repeated SMS status/list calls must reuse one cached D-Bus connection"
        );

        // Dropping/closing the cached connection forces transparent reconnect on the next call.
        backend.close_cached_for_test().await;
        let _ = backend.status().await.unwrap();
        assert_eq!(
            backend.connect_count(),
            2,
            "a closed cached D-Bus connection must reconnect cleanly on next SMS call"
        );
    }
}
