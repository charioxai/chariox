//! What a machine's device services tell the kernel by themselves: events an agent or a workflow
//! can follow, and the conditions the person is told about. Plain values, on every system.

/// Something that happened to the device and held long enough to count.
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeviceEvent {
    BatteryLow {
        percent: u8,
    },
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    BatteryFull,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    SimMissing,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    SimPinRequired,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    SimReady,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    MobileNetworkLost,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    MobileNetworkRegained,
    ConnectivityLost,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    ConnectivityRegained,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    BluetoothConnected {
        name: String,
    },
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    BluetoothDisconnected {
        name: String,
    },
}

#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
impl DeviceEvent {
    /// The name a subscriber of the `device` source picks the event by.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::BatteryLow { .. } => "battery_low",
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::BatteryFull => "battery_full",
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::SimMissing => "sim_missing",
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::SimPinRequired => "sim_pin_required",
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::SimReady => "sim_ready",
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::MobileNetworkLost => "mobile_network_lost",
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::MobileNetworkRegained => "mobile_network_regained",
            Self::ConnectivityLost => "connectivity_lost",
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::ConnectivityRegained => "connectivity_regained",
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::BluetoothConnected { .. } => "bluetooth_connected",
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::BluetoothDisconnected { .. } => "bluetooth_disconnected",
        }
    }

    /// The event in one sentence, for whoever follows the source.
    pub(crate) fn sentence(&self) -> String {
        match self {
            Self::BatteryLow { percent } => format!("The battery is low: {percent}%."),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::BatteryFull => "The battery is fully charged.".to_owned(),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::SimMissing => "There is no SIM card in the device.".to_owned(),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::SimPinRequired => "The SIM card waits for its PIN.".to_owned(),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::SimReady => "The SIM card is ready.".to_owned(),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::MobileNetworkLost => "The mobile network is lost.".to_owned(),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::MobileNetworkRegained => "The device is on the mobile network again.".to_owned(),
            Self::ConnectivityLost => "The internet connection is lost.".to_owned(),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::ConnectivityRegained => "The internet connection is back.".to_owned(),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            Self::BluetoothConnected { name } => format!("Bluetooth device {name} connected."),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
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

/// A lost-call episode the device pack repaired, reported once in Notifications.
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecoveredCallLoss {
    pub(crate) id: String,
    pub(crate) count: u32,
    pub(crate) from_at: u64,
    pub(crate) until_at: u64,
    pub(crate) repaired_at: u64,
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
    /// The device pack detected lost incoming calls and repaired the mobile connection.
    IncomingCallsRecovered(RecoveredCallLoss),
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
