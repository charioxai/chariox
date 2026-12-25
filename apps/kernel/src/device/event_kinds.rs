//! What a machine's device services tell the kernel by themselves: events an agent or a workflow
//! can follow, and the conditions the person is told about. Plain values, on every system.

/// Something that happened to the device and held long enough to count.
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeviceEvent {
    BatteryLow { percent: u8 },
    BatteryFull,
    SimMissing,
    SimPinRequired,
    SimReady,
    MobileNetworkLost,
    MobileNetworkRegained,
    ConnectivityLost,
    ConnectivityRegained,
    BluetoothConnected { name: String },
    BluetoothDisconnected { name: String },
}

#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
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
        }
    }
}

/// A state of the device the person is told about for as long as it lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceCondition {
    #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
    BatteryLow,
    #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
    SimPinRequired,
    /// The device pack tried to repair lost incoming calls and gave up.
    #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
    IncomingCallsFailed,
    /// The web issues relay tokens in a form from before this kernel's version, so the device has
    /// no remote connection until the web is updated.
    WebOlder,
}

/// What the watcher of a machine's device services reports.
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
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

/// Whether the person is being asked to turn battery saving on, and about which charge.
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BatteryQuestion {
    No,
    At { percent: u8 },
}

#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
impl From<Option<u8>> for BatteryQuestion {
    fn from(question: Option<u8>) -> Self {
        question.map_or(Self::No, |percent| Self::At { percent })
    }
}
