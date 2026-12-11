//! What a machine's device services tell the kernel by themselves: events an agent or a workflow
//! can follow, and the two conditions the person is told about. Plain values, on every system.

use std::fmt;

/// Something that happened to the device and held long enough to count.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum DeviceEvent {
    BatteryLow {
        percent: u8,
    },
    BatteryFull,
    SimMissing,
    SimPinRequired,
    SimReady,
    MobileNetworkLost,
    MobileNetworkRegained,
    ConnectivityLost,
    ConnectivityRegained,
    BluetoothConnected {
        name: String,
    },
    BluetoothDisconnected {
        name: String,
    },
    SmsReceived {
        /// Display name (resolved from Contacts) or sender phone number.
        sender: String,
        /// Sender phone number as reported by ModemManager.
        number: String,
        /// Bounded single-line snippet of the SMS body.
        snippet: String,
        /// Optional ISO-8601 timestamp from ModemManager.
        timestamp: Option<String>,
        /// Deterministic SHA-256 fingerprint for restart-safe deduplication.
        fingerprint: String,
    },
}

impl fmt::Debug for DeviceEvent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BatteryLow { percent } => formatter
                .debug_struct("BatteryLow")
                .field("percent", percent)
                .finish(),
            Self::BatteryFull => formatter.write_str("BatteryFull"),
            Self::SimMissing => formatter.write_str("SimMissing"),
            Self::SimPinRequired => formatter.write_str("SimPinRequired"),
            Self::SimReady => formatter.write_str("SimReady"),
            Self::MobileNetworkLost => formatter.write_str("MobileNetworkLost"),
            Self::MobileNetworkRegained => formatter.write_str("MobileNetworkRegained"),
            Self::ConnectivityLost => formatter.write_str("ConnectivityLost"),
            Self::ConnectivityRegained => formatter.write_str("ConnectivityRegained"),
            Self::BluetoothConnected { .. } => formatter.write_str("BluetoothConnected(..)"),
            Self::BluetoothDisconnected { .. } => formatter.write_str("BluetoothDisconnected(..)"),
            Self::SmsReceived { fingerprint, .. } => formatter
                .debug_struct("SmsReceived")
                .field("fingerprint", fingerprint)
                .finish_non_exhaustive(),
        }
    }
}

impl DeviceEvent {
    /// The name a subscriber of the `device` source picks the event by.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::BatteryLow { .. } => "battery_low",
            Self::BatteryFull => "battery_full",
            Self::SimMissing => "sim_missing",
            Self::SimPinRequired => "sim_pin_required",
            Self::SimReady => "sim_ready",
            Self::MobileNetworkLost => "mobile_network_lost",
            Self::MobileNetworkRegained => "mobile_network_regained",
            Self::ConnectivityLost => "connectivity_lost",
            Self::ConnectivityRegained => "connectivity_regained",
            Self::BluetoothConnected { .. } => "bluetooth_connected",
            Self::BluetoothDisconnected { .. } => "bluetooth_disconnected",
            Self::SmsReceived { .. } => "sms_received",
        }
    }

    /// The event in one sentence, for whoever follows the source.
    pub(crate) fn sentence(&self) -> String {
        match self {
            Self::BatteryLow { percent } => format!("The battery is low: {percent}%."),
            Self::BatteryFull => "The battery is fully charged.".to_owned(),
            Self::SimMissing => "There is no SIM card in the device.".to_owned(),
            Self::SimPinRequired => "The SIM card waits for its PIN.".to_owned(),
            Self::SimReady => "The SIM card is ready.".to_owned(),
            Self::MobileNetworkLost => "The mobile network is lost.".to_owned(),
            Self::MobileNetworkRegained => "The device is on the mobile network again.".to_owned(),
            Self::ConnectivityLost => "The internet connection is lost.".to_owned(),
            Self::ConnectivityRegained => "The internet connection is back.".to_owned(),
            Self::BluetoothConnected { name } => format!("Bluetooth device {name} connected."),
            Self::BluetoothDisconnected { name } => {
                format!("Bluetooth device {name} disconnected.")
            }
            Self::SmsReceived {
                sender, snippet, ..
            } => format!("New SMS from {sender}: {snippet}"),
        }
    }
}

/// A state of the device the person is told about for as long as it lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceCondition {
    BatteryLow,
    SimPinRequired,
}

/// What the watcher of a machine's device services reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeviceSignal {
    /// One of the followed services runs on this machine: it has device events.
    Present,
    Event(DeviceEvent),
    /// Whether the condition holds, said when it is first known and when it changes.
    Condition {
        condition: DeviceCondition,
        holds: bool,
    },
}
