//! Phone and machine device services: the Linux services a phone's system controls run on.
use super::*;
use std::fmt;
use std::time::Duration;
use zeroize::Zeroize as _;

/// One system-control area. Each is backed by the standard Linux service named in
/// [`DeviceAvailability::Available`], the same one the desktop shell uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceArea {
    /// Wi-Fi and wired networks (NetworkManager).
    Network,
    /// Bluetooth (BlueZ).
    Bluetooth,
    /// Mobile data, SIM, SMS and calls (ModemManager).
    Modem,
    /// Volume, mute and audio devices (PipeWire).
    Sound,
    /// Screen brightness (the kernel backlight, set through logind).
    Display,
    /// Battery and charging (UPower).
    Power,
    /// The address book shared with the phone's own apps (evolution-data-server).
    Contacts,
    /// Screen lock (Chariox PIN lock and the desktop shell's lock state).
    Lock,
    Airplane,
    Notifications,
    /// Phone and machine cameras (PipeWire/libcamera/V4L2 and flash LEDs).
    Camera,
    Location,
}

impl DeviceArea {
    pub const ALL: [DeviceArea; 12] = [
        DeviceArea::Network,
        DeviceArea::Bluetooth,
        DeviceArea::Modem,
        DeviceArea::Sound,
        DeviceArea::Display,
        DeviceArea::Power,
        DeviceArea::Contacts,
        DeviceArea::Lock,
        DeviceArea::Airplane,
        DeviceArea::Notifications,
        DeviceArea::Camera,
        DeviceArea::Location,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeviceCommand {
    /// Which areas this machine has; never changes any setting.
    Areas,
    /// Wi-Fi through NetworkManager.
    Wifi(WifiCommand),
    /// Bluetooth through BlueZ.
    Bluetooth(BluetoothCommand),
    /// Mobile data and the SIM through ModemManager and NetworkManager.
    Mobile(MobileCommand),
    /// Volume, mute and the default output and input through PipeWire and WirePlumber.
    Sound(SoundCommand),
    /// Screen brightness: read from the kernel backlight, set through logind.
    Display(DisplayCommand),
    /// Battery and charging through UPower; read only.
    Power(PowerCommand),
    /// The person's address book through evolution-data-server, the one the phone's own apps use.
    Contacts(ContactsCommand),
    /// Screen lock on this device: Chariox PIN lock and shell lock state.
    Lock(LockCommand),
    Airplane(AirplaneCommand),
    Notifications(NotificationsCommand),
    /// Camera listing, settings, viewfinder, photo/video capture, gallery and agent rules.
    Camera(CameraCommand),
    Location(LocationCommand),
}

/// Capturing a photo or short video may wait for sensor warm-up, countdown timer, and encoding.
pub const CAMERA_CAPTURE_WAIT: Duration = Duration::from_secs(45);

/// A Wi-Fi join answers once the network has accepted or refused the phone, at most this long
/// after NetworkManager was asked.
pub const WIFI_JOIN_WAIT: Duration = Duration::from_secs(30);
/// An owner can type a new credential on a redacted card before the join.
pub const WIFI_PASSWORD_WAIT: Duration = Duration::from_secs(90);

/// BlueZ answers a pairing or a connection only when the device has answered and, for a pairing,
/// the person has confirmed it: BlueZ gives the person 60 seconds, and the device may answer last.
pub const BLUETOOTH_LINK_WAIT: Duration = Duration::from_secs(75);
/// The person answers one pairing card within this time (row 1079). An agent's pairing waits for
/// one answer before BlueZ is asked at all.
pub const BLUETOOTH_PAIR_ANSWER_WAIT: Duration = Duration::from_secs(30);

impl DeviceCommand {
    /// A read changes nothing on the machine, so it may simply run again.
    pub fn is_read(&self) -> bool {
        matches!(
            self,
            Self::Areas
                | Self::Wifi(WifiCommand::Status {})
                | Self::Bluetooth(BluetoothCommand::Status)
                | Self::Mobile(MobileCommand::Status)
                | Self::Sound(SoundCommand::Status)
                | Self::Display(DisplayCommand::Status)
                | Self::Power(PowerCommand::Status)
                | Self::Airplane(AirplaneCommand::Status)
                | Self::Notifications(NotificationsCommand::Status)
                | Self::Contacts(
                    ContactsCommand::List { .. }
                        | ContactsCommand::Get { .. }
                        | ContactsCommand::PreviewImport { .. }
                        | ContactsCommand::ExportVcard { .. },
                )
                | Self::Lock(LockCommand::Status)
                | Self::Location(
                    LocationCommand::Status {}
                        | LocationCommand::Summary {}
                        | LocationCommand::Track { .. }
                )
                | Self::Camera(
                    CameraCommand::Status {}
                        | CameraCommand::List {}
                        | CameraCommand::Gallery { .. }
                        | CameraCommand::ReadMedia { .. }
                )
        )
    }

    /// The area whose state the command reads or changes; listing the areas belongs to none.
    pub fn area(&self) -> Option<DeviceArea> {
        Some(match self {
            Self::Areas => return None,
            Self::Wifi(_) => DeviceArea::Network,
            Self::Bluetooth(_) => DeviceArea::Bluetooth,
            Self::Mobile(_) => DeviceArea::Modem,
            Self::Sound(_) => DeviceArea::Sound,
            Self::Display(_) => DeviceArea::Display,
            Self::Power(_) => DeviceArea::Power,
            Self::Contacts(_) => DeviceArea::Contacts,
            Self::Lock(_) => DeviceArea::Lock,
            Self::Airplane(_) => DeviceArea::Airplane,
            Self::Notifications(_) => DeviceArea::Notifications,
            Self::Location(_) => DeviceArea::Location,
            Self::Camera(_) => DeviceArea::Camera,
        })
    }

    /// The read that answers everything the settings panel of `area` shows. The address book
    /// has none: its list depends on what the person searches for.
    pub fn status_of(area: DeviceArea) -> Option<Self> {
        Some(match area {
            DeviceArea::Network => Self::Wifi(WifiCommand::Status {}),
            DeviceArea::Bluetooth => Self::Bluetooth(BluetoothCommand::Status),
            DeviceArea::Modem => Self::Mobile(MobileCommand::Status),
            DeviceArea::Sound => Self::Sound(SoundCommand::Status),
            DeviceArea::Display => Self::Display(DisplayCommand::Status),
            DeviceArea::Power => Self::Power(PowerCommand::Status),
            DeviceArea::Contacts => return None,
            DeviceArea::Lock => Self::Lock(LockCommand::Status),
            DeviceArea::Airplane => Self::Airplane(AirplaneCommand::Status),
            DeviceArea::Notifications => Self::Notifications(NotificationsCommand::Status),
            DeviceArea::Location => Self::Location(LocationCommand::Status {}),
            DeviceArea::Camera => Self::Camera(CameraCommand::Status {}),
        })
    }

    /// How long the command may wait for a network or another device before it answers; zero
    /// for a command that answers as soon as the machine's own service has.
    pub fn outside_wait(&self) -> Duration {
        match self {
            Self::Wifi(WifiCommand::Connect { .. }) => WIFI_JOIN_WAIT + WIFI_PASSWORD_WAIT,
            Self::Bluetooth(BluetoothCommand::Pair { .. }) => {
                BLUETOOTH_LINK_WAIT + BLUETOOTH_PAIR_ANSWER_WAIT
            }
            Self::Bluetooth(BluetoothCommand::Connect { .. }) => BLUETOOTH_LINK_WAIT,
            Self::Camera(
                CameraCommand::CapturePhoto { .. } | CameraCommand::CaptureVideo { .. },
            ) => CAMERA_CAPTURE_WAIT,
            Self::Location(LocationCommand::Current {} | LocationCommand::Start { .. }) => {
                Duration::from_secs(240)
            }
            _ => Duration::ZERO,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
// Empty struct variants enforce deny_unknown_fields even for read-only actions.
pub enum WifiCommand {
    /// The Wi-Fi radio and the networks in range.
    Status {},
    /// Turns the Wi-Fi radio on or off.
    SetEnabled { enabled: bool },
    /// Asks the radio to look for networks; new ones appear in a later status within seconds.
    Scan {},
    /// Joins a network and answers once it accepts or refuses the connection.
    /// Saved networks reuse their settings. Since local protocol 1041 a new secured
    /// network uses an SSID-bound Vault entry or a masked owner prompt.
    Connect {
        ssid: String,
        /// A tap on an exact scan result. Its nonce identifies this selection's
        /// owner prompt, even if a different client joins the same SSID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection_id: Option<uuid::Uuid>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password_ref: Option<String>,
        /// Ask the owner to correct a password instead of trying the saved one.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        request_password: bool,
    },
    /// Forgets a saved network, so the phone no longer joins it by itself.
    Forget { ssid: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BluetoothCommand {
    /// The Bluetooth switch, whether it scans, and the devices it knows or sees.
    Status,
    /// Turns Bluetooth on or off.
    SetEnabled { enabled: bool },
    /// Starts or stops looking for devices; devices found appear in a later status within
    /// seconds. A scan ends by itself after two minutes, as the phone shell's does when its
    /// Bluetooth panel closes.
    SetDiscovering { on: bool },
    /// Pairs with a device and trusts it, so it connects again by itself.
    Pair { address: String },
    /// Connects a known device.
    Connect { address: String },
    /// Disconnects a connected device; it stays paired.
    Disconnect { address: String },
    /// Forgets a device: unpairs it and removes it from the known devices.
    Forget { address: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileCommand {
    /// The modem, its SIM, the network it is on and the mobile data switch.
    Status,
    /// Turns mobile data on or off; on keeps it on across restarts, like the phone shell's switch.
    SetDataEnabled { on: bool },
    /// Allows or forbids mobile data while roaming on another carrier's network.
    SetDataRoaming { allowed: bool },
    /// Unlocks a PIN-locked SIM with its PIN.
    UnlockSim { pin: SimPin },
    /// Unblocks a PUK-locked SIM with its PUK and sets a new PIN.
    UnlockSimPuk { puk: SimPuk, new_pin: SimPin },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SoundCommand {
    /// The sound outputs and inputs, each with its volume and whether it is muted.
    Status,
    /// Sets the volume of the default output or input, 0 to 100 percent. Mute stays as it is.
    SetVolume { target: SoundTarget, percent: u8 },
    /// Mutes or unmutes the default output or input. The volume stays as it is.
    SetMuted { target: SoundTarget, muted: bool },
    /// Makes the output or input with this `id` the default one: sound plays through it, or is
    /// recorded from it.
    SetDefault { target: SoundTarget, id: u32 },
}

/// Which side of the sound a command is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundTarget {
    /// Speakers and headphones.
    Output,
    /// Microphones.
    Input,
    /// Incoming-call ringtone and alert loudness (separate from media and in-call routes).
    Ringer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum DisplayCommand {
    /// The brightness of the machine's own screen.
    Status,
    /// Sets the screen's brightness, 1 to 100 percent. Never 0: a black screen strands the
    /// person in front of it.
    SetBrightness { percent: u8 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PowerCommand {
    /// The battery's charge, whether it charges, and whether the machine is on external power.
    Status,
}

/// How many contacts `list` answers with when the request names no `limit`.
pub const CONTACTS_LIST_LIMIT: u16 = 50;
/// The most contacts one `list` answers with.
pub const CONTACTS_LIST_LIMIT_MAX: u16 = 2000;

/// Contact data is the person's: `Debug` tells the step, the contact's id and counts only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContactsCommand {
    /// The contacts sorted by name. `query` keeps those whose name, organization or an email
    /// address contains it, or one of whose phone numbers it is: spaces, dashes and brackets do
    /// not count, and a national number finds its `+` country-code form. `limit` is 1 to 2000,
    /// 50 when absent.
    List {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
    },
    /// One contact with its note, organization, favorite/My Card flags and photo.
    Get { id: String },
    /// Adds a contact; it needs a name, a phone number or an email address.
    Create {
        name: String,
        phones: Vec<ContactPhone>,
        emails: Vec<ContactEmail>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        organization: Option<String>,
        #[serde(default)]
        favorite: bool,
        #[serde(default)]
        is_me: bool,
    },
    /// Replaces these fields of a contact: a phone, an email, the note or the organization left
    /// out is removed. Everything else the address book holds about the contact, such as its
    /// photo and addresses, stays as it is.
    Update {
        id: String,
        name: String,
        phones: Vec<ContactPhone>,
        emails: Vec<ContactEmail>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        organization: Option<String>,
        #[serde(default)]
        favorite: bool,
        #[serde(default)]
        is_me: bool,
    },
    /// Removes a contact from the address book, for the phone's own apps too.
    Delete { id: String },
    /// Dry-run preview of importing a vCard 2.1/3.0/4.0 file or inline text; mutates nothing.
    PreviewImport {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vcard_text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Imports a vCard 2.1/3.0/4.0 file or inline text, merging duplicates and recording an
    /// in-memory undo batch.
    ImportVcard {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vcard_text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Reverts a recent `import_vcard` batch, removing created contacts and restoring merged ones.
    UndoImport { batch_id: String },
    /// Exports all contacts (when `ids` is absent or empty) or the named contacts as vCard text.
    ExportVcard {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ids: Option<Vec<String>>,
    },
}

impl fmt::Debug for ContactsCommand {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List {
                query,
                limit,
                offset,
            } => formatter
                .debug_struct("List")
                .field("query", &query.as_ref().map(|_| "[REDACTED]"))
                .field("limit", limit)
                .field("offset", offset)
                .finish(),
            Self::Get { id } => formatter.debug_struct("Get").field("id", id).finish(),
            Self::Create {
                phones,
                emails,
                favorite,
                is_me,
                ..
            } => formatter
                .debug_struct("Create")
                .field("phones", &phones.len())
                .field("emails", &emails.len())
                .field("favorite", favorite)
                .field("is_me", is_me)
                .finish_non_exhaustive(),
            Self::Update {
                id,
                phones,
                emails,
                favorite,
                is_me,
                ..
            } => formatter
                .debug_struct("Update")
                .field("id", id)
                .field("phones", &phones.len())
                .field("emails", &emails.len())
                .field("favorite", favorite)
                .field("is_me", is_me)
                .finish_non_exhaustive(),
            Self::Delete { id } => formatter.debug_struct("Delete").field("id", id).finish(),
            Self::PreviewImport { vcard_text, path } => formatter
                .debug_struct("PreviewImport")
                .field("has_vcard_text", &vcard_text.is_some())
                .field("has_path", &path.is_some())
                .finish(),
            Self::ImportVcard { vcard_text, path } => formatter
                .debug_struct("ImportVcard")
                .field("has_vcard_text", &vcard_text.is_some())
                .field("has_path", &path.is_some())
                .finish(),
            Self::UndoImport { batch_id } => formatter
                .debug_struct("UndoImport")
                .field("batch_id", batch_id)
                .finish(),
            Self::ExportVcard { ids } => formatter
                .debug_struct("ExportVcard")
                .field("ids_count", &ids.as_ref().map(Vec::len))
                .finish(),
        }
    }
}

/// One phone number of a contact, written as the person wrote it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactPhone {
    pub number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<ContactPhoneLabel>,
}

impl fmt::Debug for ContactPhone {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ContactPhone([REDACTED])")
    }
}

/// The labels the phone's contacts app shows for a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactPhoneLabel {
    Mobile,
    Home,
    Work,
    /// Another kind of number, such as a fax.
    Other,
}

/// One email address of a contact.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactEmail {
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<ContactEmailLabel>,
}

impl fmt::Debug for ContactEmail {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ContactEmail([REDACTED])")
    }
}

/// The labels the phone's contacts app shows for an email address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactEmailLabel {
    Home,
    Work,
    Other,
}

/// A SIM PIN the person typed. Redacted in `Debug`, request logs and replays; zeroed on drop.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SimPin(String);

impl SimPin {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SimPin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SimPin([REDACTED])")
    }
}

impl Drop for SimPin {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// A SIM PUK the person typed. Redacted in `Debug`, request logs and replays; zeroed on drop.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SimPuk(String);

impl SimPuk {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SimPuk {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SimPuk([REDACTED])")
    }
}

impl Drop for SimPuk {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum LockCommand {
    /// Current screen-lock state (whether a PIN is set, locked status, auto-lock timeout).
    Status,
    /// Locks this device immediately.
    Lock,
    /// Unlocks Chariox's screen lock with the person's PIN.
    Unlock { pin: DevicePin },
    /// Sets or changes the Chariox screen-lock PIN (4 to 12 digits). Changing an existing PIN
    /// requires `current_pin`.
    SetPin {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_pin: Option<DevicePin>,
        new_pin: DevicePin,
    },
    /// Clears the Chariox screen-lock PIN after verifying `current_pin`.
    ClearPin { current_pin: DevicePin },
    /// Starts or stops listening on this device's own locked screen, as a double press of its power key does.
    Talk { on: bool },
    /// Which agent the person sees on this device's own screen, so that a double press of the power key talks to it.
    /// `None`: the default Assistant.
    TalkTo {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<LockTalkAgent>,
    },
    /// Whether a double press of the power key talks to an agent, also while the device is locked.
    SetTalkWhileLocked { on: bool },
    /// Sets the idle/screen-off auto-lock delay in seconds (`None` = manual lock only).
    SetAutoLock {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seconds: Option<u64>,
    },
}

/// A device screen-lock PIN the person typed. Redacted in `Debug`, request logs and replays;
/// zeroed on drop.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DevicePin(String);

impl DevicePin {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DevicePin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DevicePin([REDACTED])")
    }
}

impl Drop for DevicePin {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceRequest {
    pub command: DeviceCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeviceAvailability {
    /// The area's service runs here; `service` names it for the person.
    Available { service: String },
    /// This machine has no such service; `reason` says what is missing.
    Absent { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceAreaStatus {
    pub area: DeviceArea,
    pub availability: DeviceAvailability,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeviceResult {
    /// Every area in [`DeviceArea::ALL`] order.
    Areas {
        areas: Vec<DeviceAreaStatus>,
    },
    /// The Wi-Fi state after the command.
    Wifi {
        wifi: WifiState,
    },
    /// The Bluetooth state after the command.
    Bluetooth {
        bluetooth: BluetoothState,
    },
    /// The mobile state after the command.
    Mobile {
        mobile: MobileState,
    },
    /// The sound state after the command.
    Sound {
        sound: SoundState,
    },
    /// The screen's state after the command.
    Display {
        display: DisplayState,
    },
    /// The battery's state.
    Power {
        power: PowerState,
    },
    /// What the contacts command found or left in the address book.
    Contacts {
        contacts: ContactsResult,
    },
    /// The device screen-lock state after the command.
    Lock {
        lock: LockState,
    },
    Airplane {
        airplane: AirplaneState,
    },
    Notifications {
        notifications: NotificationsState,
    },
    Location {
        location: Box<LocationResult>,
    },
    /// The camera state, capture result, preview frame or gallery output.
    Camera {
        camera: Box<CameraResult>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WifiState {
    /// The person's Wi-Fi switch.
    pub enabled: bool,
    /// False while a hardware switch or airplane mode keeps the radio off.
    pub radio_available: bool,
    /// The joined network first, then by signal strength; one entry per network name.
    pub networks: Vec<WifiNetwork>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WifiNetwork {
    pub ssid: String,
    /// Signal strength in percent.
    pub strength: u8,
    pub security: WifiSecurity,
    pub connected: bool,
    /// The phone has settings for it and joins it by itself.
    pub saved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WifiSecurity {
    Open,
    /// WPA/WPA2/WPA3 personal: one password.
    Password,
    /// 802.1X: a user name and certificate; joined from the phone's own settings for now.
    Enterprise,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BluetoothState {
    /// The person's Bluetooth switch.
    pub enabled: bool,
    /// The adapter is looking for devices, for this kernel or another client such as the shell.
    pub discovering: bool,
    /// Paired devices and the named devices in range: connected first, then paired, then by
    /// name; never reordered by signal.
    pub devices: Vec<BluetoothDevice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BluetoothDevice {
    /// The device's address (`AA:BB:CC:DD:EE:FF`); commands name a device by it.
    pub address: String,
    /// The name the person sees: the device's alias, or its address for a paired device that
    /// never told its name.
    pub name: String,
    pub kind: BluetoothDeviceKind,
    pub paired: bool,
    pub connected: bool,
    /// Battery charge in percent, for devices that report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_percent: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BluetoothDeviceKind {
    /// Headsets, headphones and speakers.
    Audio,
    Keyboard,
    /// Mice and tablets.
    Pointer,
    Phone,
    Computer,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileState {
    pub sim: SimState,
    /// The first nonblank number the modem reports for the ready SIM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_number: Option<String>,
    /// The carrier the phone is registered with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operator: Option<String>,
    pub registration: MobileRegistration,
    /// The best radio generation in use, while registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_technology: Option<MobileAccessTechnology>,
    /// Signal strength in percent.
    pub signal_percent: u8,
    /// The person's mobile data switch.
    pub data_enabled: bool,
    /// Mobile data is up now.
    pub data_connected: bool,
    /// Mobile data may run while roaming on another carrier's network.
    pub data_roaming_allowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum SimState {
    /// No SIM card is in the phone.
    Missing,
    /// The SIM waits for its PIN; `retries_left` wrong PINs block it until its PUK is entered.
    PinRequired {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retries_left: Option<u8>,
    },
    /// Too many wrong PINs blocked the SIM; only the carrier's PUK unblocks it.
    PukRequired {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retries_left: Option<u8>,
    },
    /// The phone is locked to another carrier or SIM; only that carrier unlocks it.
    CarrierLocked,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileRegistration {
    /// On the SIM's own carrier.
    Home,
    /// On another carrier's network.
    Roaming,
    Searching,
    /// The network refused the SIM.
    Denied,
    /// Not on any network.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MobileAccessTechnology {
    #[serde(rename = "2g")]
    G2,
    #[serde(rename = "3g")]
    G3,
    #[serde(rename = "4g")]
    G4,
    #[serde(rename = "5g")]
    G5,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RingerState {
    /// Incoming-call ringer volume in percent (0 to 100).
    pub volume_percent: u8,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundState {
    /// Speakers and headphones: the default one first, then by name.
    pub outputs: Vec<SoundDevice>,
    /// Microphones: the default one first, then by name.
    pub inputs: Vec<SoundDevice>,
    /// Separate incoming-call ringer loudness, persisted alongside call volumes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ringer: Option<RingerState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundDevice {
    /// PipeWire's number for the device; `set_default` names a device by it. It changes when
    /// the device is plugged in again or PipeWire restarts.
    pub id: u32,
    /// The name the person sees in the shell's sound settings.
    pub name: String,
    /// Sound plays through this output, or is recorded from this input.
    pub default: bool,
    /// Volume in percent; 100 also for a volume boosted above it.
    pub volume_percent: u8,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayState {
    /// The backlight's brightness in percent of its range.
    pub brightness_percent: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PowerState {
    /// The battery's charge in percent; a machine with several batteries reports them as one.
    pub battery_percent: u8,
    pub state: BatteryState,
    /// Seconds until the battery is empty, while it discharges and the machine can estimate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_to_empty: Option<u64>,
    /// Seconds until the battery is full, while it charges and the machine can estimate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_to_full: Option<u64>,
    /// A charger or another external supply powers the machine.
    pub on_external_power: bool,
    pub warning: BatteryWarning,
    /// Why a plugged-in battery is not actively charging; omitted while charging or unplugged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_charging_reason: Option<NotChargingReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotChargingReason {
    /// Battery or charger temperature is outside the safe charging range (JEITA thermal protection).
    Thermal,
    /// A configured charge limit has been reached.
    ChargeLimit,
    /// Charging is paused by the system or user (`input_suspend` / charge inhibit).
    Paused,
    /// Plugged into a low-power USB source that cannot keep up with current draw.
    WeakCharger,
    /// Battery is full and holding charge on external power.
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryState {
    Charging,
    Discharging,
    Full,
    /// On external power and holding its charge, as when a charge limit is reached.
    NotCharging,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryWarning {
    None,
    Low,
    Critical,
    /// So low that the machine is about to shut down or hibernate by itself.
    ShutdownImminent,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContactsResult {
    /// The answer to `list`: the first `limit` matching contacts by name, then by id. `total`
    /// counts every match, so it is larger than the list when the limit cut it.
    List {
        contacts: Vec<ContactSummary>,
        total: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_offset: Option<u32>,
    },
    /// The answer to `get`, `create` and `update`: the contact as the address book holds it now.
    Contact { contact: Contact },
    /// The answer to `delete`: the contact with this id is gone.
    Deleted { id: String },
    /// The answer to `preview_import`: what importing this vCard payload would create or merge.
    ImportPreview {
        total_in_file: u32,
        new_count: u32,
        merge_count: u32,
        unchanged_count: u32,
        skipped_count: u32,
        items: Vec<ContactImportPreviewItem>,
    },
    /// The answer to `import_vcard`: what was created or merged and the batch id for undo.
    Imported {
        batch_id: String,
        total_in_file: u32,
        created: u32,
        merged: u32,
        unchanged: u32,
        skipped: u32,
    },
    /// The answer to `undo_import`: how many contacts were removed and restored.
    ImportUndone {
        batch_id: String,
        removed: u32,
        restored: u32,
    },
    /// The answer to `export_vcard`: vCard text for the exported contacts.
    Exported { vcard_text: String, count: u32 },
}

impl fmt::Debug for ContactsResult {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List {
                contacts,
                total,
                next_offset,
            } => formatter
                .debug_struct("List")
                .field("contacts", contacts)
                .field("total", total)
                .field("next_offset", next_offset)
                .finish(),
            Self::Contact { contact } => formatter
                .debug_struct("Contact")
                .field("contact", contact)
                .finish(),
            Self::Deleted { id } => formatter.debug_struct("Deleted").field("id", id).finish(),
            Self::ImportPreview {
                total_in_file,
                new_count,
                merge_count,
                unchanged_count,
                skipped_count,
                items,
            } => formatter
                .debug_struct("ImportPreview")
                .field("total_in_file", total_in_file)
                .field("new_count", new_count)
                .field("merge_count", merge_count)
                .field("unchanged_count", unchanged_count)
                .field("skipped_count", skipped_count)
                .field("items", &items.len())
                .finish(),
            Self::Imported {
                batch_id,
                total_in_file,
                created,
                merged,
                unchanged,
                skipped,
            } => formatter
                .debug_struct("Imported")
                .field("batch_id", batch_id)
                .field("total_in_file", total_in_file)
                .field("created", created)
                .field("merged", merged)
                .field("unchanged", unchanged)
                .field("skipped", skipped)
                .finish(),
            Self::ImportUndone {
                batch_id,
                removed,
                restored,
            } => formatter
                .debug_struct("ImportUndone")
                .field("batch_id", batch_id)
                .field("removed", removed)
                .field("restored", restored)
                .finish(),
            Self::Exported { vcard_text, count } => formatter
                .debug_struct("Exported")
                .field("bytes", &vcard_text.len())
                .field("count", count)
                .finish(),
        }
    }
}

/// What importing one vCard entry would do to the address book.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactImportAction {
    Create,
    Merge,
    Unchanged,
}

/// One non-skipped contact in a vCard import preview. `Debug` tells the action, target id and counts only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactImportPreviewItem {
    pub action: ContactImportAction,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_name: Option<String>,
    pub phones: Vec<ContactPhone>,
    pub emails: Vec<ContactEmail>,
    pub has_photo: bool,
}

impl fmt::Debug for ContactImportPreviewItem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ContactImportPreviewItem")
            .field("action", &self.action)
            .field("existing_id", &self.existing_id)
            .field("phones", &self.phones.len())
            .field("emails", &self.emails.len())
            .field("has_photo", &self.has_photo)
            .finish_non_exhaustive()
    }
}

/// A contact as a list shows it. `Debug` tells its id and counts only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactSummary {
    /// The address book's own id of the contact; `get`, `update` and `delete` name it by this.
    pub id: String,
    /// The name the phone's apps show; empty for a contact saved with a number or address only.
    pub name: String,
    pub phones: Vec<ContactPhone>,
    pub emails: Vec<ContactEmail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub is_me: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo_data_url: Option<String>,
}

impl fmt::Debug for ContactSummary {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ContactSummary")
            .field("id", &self.id)
            .field("phones", &self.phones.len())
            .field("emails", &self.emails.len())
            .field("favorite", &self.favorite)
            .field("is_me", &self.is_me)
            .field("has_photo", &self.photo_data_url.is_some())
            .finish_non_exhaustive()
    }
}

/// A contact with everything Chariox reads of it. `Debug` tells its id and counts only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contact {
    /// The address book's own id of the contact; `get`, `update` and `delete` name it by this.
    pub id: String,
    /// The name the phone's apps show; empty for a contact saved with a number or address only.
    pub name: String,
    pub phones: Vec<ContactPhone>,
    pub emails: Vec<ContactEmail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub is_me: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo_data_url: Option<String>,
}

impl fmt::Debug for Contact {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Contact")
            .field("id", &self.id)
            .field("phones", &self.phones.len())
            .field("emails", &self.emails.len())
            .field("favorite", &self.favorite)
            .field("is_me", &self.is_me)
            .field("has_photo", &self.photo_data_url.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockNotificationKind {
    Messages,
    MissedCalls,
    Notifications,
}

/// Privacy-safe lock-screen notification count. Never carries sender names, message bodies,
/// room titles, or card details while the device is locked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockNotificationSummary {
    pub kind: LockNotificationKind,
    pub count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockScreenCardKind {
    NeedsYou,
    Message,
    Call,
    Notice,
}

/// A banner-worthy Inbox card on a locked device screen, named only by its kind and optional
/// non-PII source label (`origin_label`, row 1386): under the row 1156 locked-privacy rule
/// `title` and `body` are generic kernel text, never the card's own words, `origin_label`
/// carries only non-PII source names (e.g. `"Call agent"`, `"Assistant"`, or an App display
/// name — never room titles, custom agent/assistant names, or card details), and `card_id` is
/// an opaque hash (never raw user/thread ids).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockScreenCard {
    pub card_id: String,
    pub kind: LockScreenCardKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_label: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockState {
    /// Whether a Chariox screen-lock PIN is configured on this machine.
    pub pin_configured: bool,
    /// Configured PIN digit length (4..=12) when a PIN is set, used by the lock screen to
    /// auto-submit 4-digit passcodes and show an OK key for longer passcodes. Never the PIN itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_length: Option<u8>,
    /// True when either Chariox's PIN lock or the desktop shell lock is active.
    pub locked: bool,
    /// True when Chariox's own PIN lock is active (unlocks with `LockCommand::Unlock`).
    pub chariox_locked: bool,
    /// True when the Linux desktop shell (logind `LockedHint` or `org.gnome.ScreenSaver`) is locked.
    pub shell_locked: bool,
    /// True when the screen backlight reports blanked (`bl_power != 0`).
    pub screen_blanked: bool,
    /// Delay in seconds before auto-locking after screen blank (`None` = manual only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_lock_secs: Option<u64>,
    /// Consecutive failed PIN attempts since the last unlock.
    pub failed_attempts: u32,
    /// Milliseconds remaining before another PIN attempt is accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    /// True when the requesting client is this device's own screen (loopback/local direct
    /// transport or a persisted screen browser thumbprint), so the client renders the full-screen
    /// lock overlay while `locked` is true. Remote owner clients receive `false`.
    #[serde(default)]
    pub enforced_for_client: bool,
    /// Privacy-safe notification counts shown on the lock screen without content until unlocked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notifications: Vec<LockNotificationSummary>,
    /// True when Do Not Disturb is active on this device, suppressing lock-screen cards.
    #[serde(default)]
    pub do_not_disturb: bool,
    /// Redacted summaries of banner-worthy Inbox cards for the lock screen. Populated only for
    /// owner terminals while `locked && !do_not_disturb`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<LockScreenCard>,
    /// What the phone hears after a double press of its power key. Only for this device's own locked screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub talk: Option<LockTalk>,
    /// Whether a double press of the power key talks to an agent. `None`: the person was not asked yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub talk_while_locked: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockTalkAgent {
    pub session_id: String,
    pub agent_id: String,
}

/// Talking to the locked phone, from the double press until the screen goes dark or the phone is unlocked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockTalk {
    pub state: LockTalkState,
    /// The words understood so far.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub words: String,
    /// How loud it was, 0 to 100, the newest last. Empty in silence, and when the microphone is off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub levels: Vec<u8>,
    /// The name of the agent that listens and answers.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// What it has answered so far, as it is said.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answer: String,
}

impl LockTalk {
    pub fn new(state: LockTalkState) -> Self {
        Self {
            state,
            words: String::new(),
            levels: Vec::new(),
            agent: String::new(),
            answer: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockTalkState {
    /// The microphone records.
    Listening,
    /// The person stopped; the last words are being worked out. The microphone is off, as in every later state.
    Understanding,
    Heard,
    /// The agent has the words; its answer has not begun.
    Thinking,
    Answering,
    Answered,
    /// The agent wants to do something that waits for the unlock.
    WaitsForUnlock,
    NothingHeard,
    NoMicrophone,
    /// The speech recognition model is not on this device.
    NoSpeechModel,
    /// There is no agent to talk to.
    NoAgent,
    /// The person has not turned talking while locked on.
    TurnedOff,
    /// The person has not recorded their voice, so nobody can be told from them.
    VoiceNotRecorded,
    /// It did not sound like the person; no agent gets the words.
    AnotherVoice,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum AirplaneCommand {
    Status,
    SetEnabled { enabled: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AirplaneState {
    pub enabled: bool,
    pub wifi: bool,
    /// NetworkManager's WWAN radio switch, independent of a data profile's autoconnect.
    pub mobile: bool,
    pub bluetooth: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum NotificationsCommand {
    Status,
    SetDoNotDisturb { enabled: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationsState {
    pub do_not_disturb: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraFacing {
    Back,
    Front,
    External,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraFlashMode {
    #[default]
    Off,
    Auto,
    On,
    Torch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraCaptureMode {
    #[default]
    Photo,
    Video,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraAgentPolicy {
    #[default]
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraResolution {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraDevice {
    pub id: String,
    pub name: String,
    pub facing: CameraFacing,
    pub resolutions: Vec<CameraResolution>,
    pub has_flash: bool,
    /// Minimum zoom factor in tenths (10 = 1.0x).
    pub min_zoom_tenths: u16,
    /// Maximum zoom factor in tenths (40 = 4.0x).
    pub max_zoom_tenths: u16,
    /// Sensor mount rotation in degrees (0, 90, 180, 270).
    pub rotation_degrees: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<CameraResolution>,
    pub flash: CameraFlashMode,
    /// Countdown timer in seconds (0, 3, or 10; bounded 0..=10).
    pub timer_seconds: u8,
    /// Digital zoom factor in tenths (10 = 1.0x).
    pub zoom_tenths: u16,
    pub mode: CameraCaptureMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraActivity {
    pub in_use: bool,
    pub recording: bool,
    pub viewfinder_open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_camera_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraMediaKind {
    Photo,
    Video,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraMediaItem {
    pub path: String,
    pub name: String,
    pub kind: CameraMediaKind,
    pub mime_type: String,
    pub size_bytes: u64,
    pub created_at_ms: u64,
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facing: Option<CameraFacing>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraPolicy {
    pub allow_agents: CameraAgentPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraState {
    pub revision: u64,
    pub cameras: Vec<CameraDevice>,
    pub settings: CameraSettings,
    pub active: CameraActivity,
    pub policy: CameraPolicy,
    pub save_dir: String,
    pub gallery: Vec<CameraMediaItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraPreviewFrame {
    pub camera_id: String,
    pub mime_type: String,
    pub data_base64: String,
    pub width: u32,
    pub height: u32,
    pub timestamp_ms: u64,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CameraCommand {
    /// Full camera state: available lenses, current settings, live in-use indicator, policy and gallery.
    Status {},
    /// List available cameras on this machine.
    List {},
    /// Update active camera settings (lens, resolution, flash, timer, zoom, photo/video mode).
    SetSettings {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        camera_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lens: Option<CameraFacing>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<CameraResolution>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        flash: Option<CameraFlashMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timer_seconds: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zoom_tenths: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<CameraCaptureMode>,
    },
    /// Open the viewfinder and activate the visible in-use indicator.
    StartViewfinder {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        camera_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lens: Option<CameraFacing>,
    },
    /// Close the viewfinder and clear the in-use indicator when idle.
    StopViewfinder {},
    /// Read one live viewfinder preview frame.
    PreviewFrame {},
    /// Take a still photo and save it to the machine's Files (`Pictures/Camera`).
    CapturePhoto {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        camera_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lens: Option<CameraFacing>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<CameraResolution>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        flash: Option<CameraFlashMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timer_seconds: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zoom_tenths: Option<u16>,
    },
    /// Record a short video clip (1..=30s) and save it to the machine's Files (`Pictures/Camera`).
    CaptureVideo {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_seconds: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        camera_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lens: Option<CameraFacing>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<CameraResolution>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        flash: Option<CameraFlashMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zoom_tenths: Option<u16>,
    },
    /// List captured photos and videos saved in the camera folder.
    Gallery {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    /// Read one captured file from the camera folder as base64 for previewing in the gallery.
    ReadMedia { path: String },
    /// Remove one captured file from the camera folder.
    DeleteMedia { path: String },
    /// Owner-only: update the person's rule for agent camera access.
    SetPolicy { allow_agents: CameraAgentPolicy },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CameraResult {
    State {
        state: CameraState,
    },
    Cameras {
        cameras: Vec<CameraDevice>,
    },
    Preview {
        frame: CameraPreviewFrame,
        state: CameraState,
    },
    Captured {
        item: CameraMediaItem,
        state: CameraState,
    },
    Gallery {
        items: Vec<CameraMediaItem>,
        save_dir: String,
        revision: u64,
    },
    Media {
        item: CameraMediaItem,
        data_base64: String,
    },
    Deleted {
        path: String,
        state: CameraState,
    },
}

/// Only status is pushed to panel subscribers. Coordinates require an explicit request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocationCommand {
    Summary {},
    SetAgents {
        allowed: bool,
    },
    Status {},
    SetEnabled {
        enabled: bool,
    },
    Current {},
    Start {
        interval_s: u32,
    },
    Track {
        #[serde(default)]
        offset: u32,
    },
    Stop {},
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocationPoint {
    /// Signed decimal degrees multiplied by 10,000,000.
    pub latitude_e7: i32,
    /// Signed decimal degrees multiplied by 10,000,000.
    pub longitude_e7: i32,
    pub accuracy_m: Option<u32>,
    pub accuracy_estimated: bool,
    pub time_ms: u64,
    pub source: LocationSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocationSource {
    Gps,
    GeoClue,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocationResult {
    pub allow_agents: bool,
    pub enabled: bool,
    pub in_use: bool,
    pub tracking: bool,
    pub actor: Option<String>,
    pub interval_s: Option<u32>,
    pub issue: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<LocationPoint>,
    pub track: Option<LocationTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocationTrack {
    pub first_fix_wait_ms: Option<u64>,
    pub first_accuracy_m: Option<u32>,
    pub first_accuracy_estimated: bool,
    pub first_source: Option<LocationSource>,
    pub started_ms: u64,
    pub elapsed_s: u64,
    pub distance_m: u64,
    pub pace_s_per_km: Option<u64>,
    pub point_count: u32,
    pub next_offset: Option<u32>,
}
