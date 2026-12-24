// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! The services of device service v1, their methods, capabilities and payload types.

use serde::{Deserialize, Serialize};

/// One part of a device. A pack serves any subset; the kernel's generic implementation serves the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Service {
    /// Voice calls, SIM and cellular data.
    Telephony,
    /// Text messages.
    Sms,
    /// Call audio routing and streams, ringer, volume keys, haptic and sound feedback.
    Audio,
    /// Cameras, flash and sensor quirks.
    Camera,
    /// Proximity now; ambient light and orientation reserved.
    Sensors,
    /// Battery, charger and CPU boost hints; suspend and wake locks reserved.
    Power,
    /// Panel geometry and cutout, backlight; rotation reserved.
    Display,
    /// Screen state (blanked, locked) and wake.
    Lock,
}

impl Service {
    pub const ALL: [Service; 8] = [
        Service::Telephony,
        Service::Sms,
        Service::Audio,
        Service::Camera,
        Service::Sensors,
        Service::Power,
        Service::Display,
        Service::Lock,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Service::Telephony => "telephony",
            Service::Sms => "sms",
            Service::Audio => "audio",
            Service::Camera => "camera",
            Service::Sensors => "sensors",
            Service::Power => "power",
            Service::Display => "display",
            Service::Lock => "lock",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|service| service.as_str() == name)
    }
}

impl std::fmt::Display for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Service names a later version may define. A manifest may not use them in v1 and the kernel answers
/// `unsupported` for them: device tree and firmware recipes stay with the board support package.
pub const RESERVED_SERVICES: [&str; 2] = ["platform", "input"];

/// Capability names reserved in v1 for parts no implementation serves yet. A pack must not list them.
pub const RESERVED_CAPABILITIES: [&str; 5] = [
    "sensors.ambient_light",
    "sensors.orientation",
    "display.rotation",
    "power.suspend",
    "power.wakelock",
];

pub mod telephony {
    use serde::{Deserialize, Serialize};

    pub const LIST_MODEMS: &str = "list_modems";
    pub const LIST_CALLS: &str = "list_calls";
    pub const DIAL: &str = "dial";
    pub const ACCEPT: &str = "accept";
    pub const HANGUP: &str = "hangup";
    pub const SEND_DTMF: &str = "send_dtmf";
    /// Event on a subscribed connection: the set of modems changed.
    pub const EVENT_MODEMS: &str = "modems";
    /// Event on a subscribed connection: a call appeared, changed state or ended.
    pub const EVENT_CALLS: &str = "calls";

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Modem {
        /// Decimal digits, unique on the device.
        pub id: String,
        pub manufacturer: Option<String>,
        pub model: Option<String>,
        /// The modem has a voice interface.
        pub voice_capable: bool,
        /// ModemManager's modem state names: `failed`, `unknown`, `initializing`, `locked`, `disabled`,
        /// `disabling`, `enabling`, `enabled`, `searching`, `registered`, `disconnecting`, `connecting`,
        /// `connected`. Calls other than emergency calls need `registered` or a connected state.
        pub state: String,
        #[serde(default)]
        pub own_numbers: Vec<String>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Direction {
        Incoming,
        Outgoing,
        Unknown,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum CallState {
        Unknown,
        Dialing,
        RingingOut,
        RingingIn,
        Active,
        Held,
        Waiting,
        Terminated,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Call {
        /// Decimal digits, unique on the modem.
        pub id: String,
        pub modem_id: String,
        pub number: String,
        pub direction: Direction,
        pub state: CallState,
        pub state_reason: Option<String>,
        pub started_at_ms: Option<u64>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct ModemParams {
        pub modem_id: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct DialParams {
        pub modem_id: String,
        pub number: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct CallParams {
        pub modem_id: String,
        pub call_id: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct DtmfParams {
        pub modem_id: String,
        pub call_id: String,
        pub tones: String,
    }
}

pub mod sms {
    use serde::{Deserialize, Serialize};

    pub const STATUS: &str = "status";
    pub const LIST_RECEIVED: &str = "list_received";
    pub const SEND: &str = "send";
    pub const DELETE: &str = "delete";
    /// Event on a subscribed connection: one received message ([`Message`]).
    pub const EVENT_RECEIVED: &str = "received";
    /// Event: the modem came, went or got ready (no data: the kernel asks `status` and
    /// `list_received` again).
    pub const EVENT_MODEM: &str = "modem";

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Status {
        pub sms_capable: bool,
        pub modem_name: Option<String>,
        pub reason: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Message {
        /// The pack's handle of the stored message, used to delete it.
        pub handle: String,
        pub number: String,
        pub text: String,
        /// 0 when the modem does not know when the text came.
        pub timestamp_ms: u64,
        pub received: bool,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SendParams {
        pub number: String,
        pub text: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Sent {
        pub handle: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct DeleteParams {
        pub handle: String,
    }
}

pub mod audio {
    use serde::{Deserialize, Serialize};

    pub const START_CALL_AUDIO: &str = "start_call_audio";
    pub const STOP_CALL_AUDIO: &str = "stop_call_audio";
    pub const SET_ROUTE: &str = "set_route";
    pub const ROUTE: &str = "route";
    pub const HAND_TO_PERSON: &str = "hand_to_person";
    pub const HAND_TO_KERNEL_VOICE: &str = "hand_to_kernel_voice";
    pub const FEEDBACK: &str = "feedback";

    /// The handle names ALSA PCMs the kernel opens itself (`arecord`/`aplay`) for its call voice.
    pub const CAP_STREAMS_ALSA: &str = "audio.streams.alsa";
    /// The program plays sound and vibration for alerts (`feedback`).
    pub const CAP_FEEDBACK: &str = "audio.feedback";

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum AudioUse {
        /// The person talks: the phone's microphone stays with the call.
        Person,
        /// The kernel's voice talks: the phone's microphone is cut, the kernel plays into the uplink.
        KernelVoice,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct StartParams {
        pub call_id: String,
        pub audio_use: AudioUse,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct CallParams {
        pub call_id: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "state", rename_all = "snake_case")]
    pub enum Mode {
        /// The sound card is in call mode (earpiece and microphone routes for the person).
        Call,
        /// The call goes on without call mode; `reason` is shown on the call.
        Refused { reason: String },
        /// The device has no separate call mode.
        NotUsed,
    }

    /// What `start_call_audio` answers: where the call's audio is, for the kernel's own voice.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Handle {
        pub call_id: String,
        /// ALSA PCM the kernel plays into for the caller to hear (with [`CAP_STREAMS_ALSA`]), else a label.
        pub playback: String,
        /// ALSA PCM the kernel records the caller from (with [`CAP_STREAMS_ALSA`]), else a label.
        pub capture: String,
        pub sample_rate_hz: u32,
        pub channels: u16,
        pub mode: Mode,
        pub audio_use: AudioUse,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Route {
        pub muted: bool,
        pub speaker: bool,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SetRouteParams {
        pub call_id: String,
        pub muted: bool,
        pub speaker: bool,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Urgency {
        Normal,
        Critical,
    }

    /// Sound and vibration for one alert. `event` uses the freedesktop/feedbackd event names
    /// (`message-new-instant`, `phone-incoming-call`, ...).
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct FeedbackParams {
        pub event: String,
        pub urgency: Urgency,
    }
}

pub mod camera {
    use serde::{Deserialize, Serialize};

    pub const LIST_CAMERAS: &str = "list_cameras";
    pub const SET_TORCH: &str = "set_torch";
    pub const PREVIEW: &str = "preview";
    pub const PHOTO: &str = "photo";
    pub const VIDEO: &str = "video";

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Facing {
        Front,
        Back,
        External,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Resolution {
        pub width: u32,
        pub height: u32,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Camera {
        pub id: String,
        pub label: String,
        pub facing: Facing,
        pub resolutions: Vec<Resolution>,
        pub has_flash: bool,
        /// Zoom range in tenths (10 = 1.0x).
        #[serde(default = "one_x")]
        pub min_zoom_tenths: u16,
        #[serde(default = "one_x")]
        pub max_zoom_tenths: u16,
        /// Sensor mount rotation in degrees (0, 90, 180, 270).
        #[serde(default)]
        pub rotation_degrees: u16,
    }

    fn one_x() -> u16 {
        10
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Flash {
        Off,
        On,
        Auto,
        /// The flash stays lit for the whole capture.
        Torch,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct TorchParams {
        pub enabled: bool,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct CaptureParams {
        pub camera_id: String,
        pub width: u32,
        pub height: u32,
        pub zoom_tenths: u16,
        pub flash: Flash,
        /// Video only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub seconds: Option<u8>,
    }

    /// A picture or a clip, bytes inline in base64.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Capture {
        pub mime_type: String,
        pub width: u32,
        pub height: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub duration_ms: Option<u64>,
        pub data_base64: String,
    }
}

pub mod sensors {
    use serde::{Deserialize, Serialize};

    pub const PROXIMITY: &str = "proximity";
    /// Event on a subscribed connection: a new [`Proximity`] reading.
    pub const EVENT_PROXIMITY: &str = "proximity";

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Proximity {
        /// Something is close to the screen (the phone is at the ear).
        pub near: bool,
    }
}

pub mod power {
    use serde::{Deserialize, Serialize};

    pub const BATTERY: &str = "battery";
    pub const BOOST: &str = "boost";

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Charging {
        Charging,
        Discharging,
        Full,
        NotCharging,
        Unknown,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Battery {
        pub present: bool,
        /// 0..=100.
        pub percent: Option<u8>,
        pub charging: Charging,
    }

    /// A short CPU boost for responsiveness (a touch, a call starting).
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct BoostParams {
        pub reason: String,
        pub millis: u32,
    }
}

pub mod display {
    use serde::{Deserialize, Serialize};

    pub const PANEL: &str = "panel";
    pub const BACKLIGHT: &str = "backlight";
    pub const SET_BACKLIGHT: &str = "set_backlight";

    /// A part of the panel that shows nothing (a notch or a camera hole), in panel pixels from the top left.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Cutout {
        pub left_px: u32,
        pub right_px: u32,
        pub top_px: u32,
        /// Absent when the pack does not know the height; the kiosk's `top_inset` gives it then.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub bottom_px: Option<u32>,
    }

    /// The panel as the person holds the phone upright.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Panel {
        pub width_px: u32,
        pub height_px: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub corner_radius_px: Option<u32>,
        #[serde(default)]
        pub cutouts: Vec<Cutout>,
    }

    impl Panel {
        /// The share of the width left of the first top cutout: how much room a status bar has on each side of a
        /// centred notch. `None` without a cutout.
        pub fn wing_ratio(&self) -> Option<f64> {
            let cutout = self.cutouts.first()?;
            (self.width_px > 0).then(|| f64::from(cutout.left_px) / f64::from(self.width_px))
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Backlight {
        /// 0..=100.
        pub percent: u8,
    }
}

pub mod lock {
    use serde::{Deserialize, Serialize};

    pub const SCREEN: &str = "screen";
    pub const WAKE: &str = "wake";
    /// Event on a subscribed connection: a new [`Screen`] state.
    pub const EVENT_SCREEN: &str = "screen";

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Screen {
        /// The panel shows nothing (off, or blanked by the session).
        pub blanked: bool,
    }
}

/// The methods a service defines in v1 (besides `hello` and `subscribe`).
pub fn methods(service: Service) -> &'static [&'static str] {
    match service {
        Service::Telephony => &[
            telephony::LIST_MODEMS,
            telephony::LIST_CALLS,
            telephony::DIAL,
            telephony::ACCEPT,
            telephony::HANGUP,
            telephony::SEND_DTMF,
        ],
        Service::Sms => &[sms::STATUS, sms::LIST_RECEIVED, sms::SEND, sms::DELETE],
        Service::Audio => &[
            audio::START_CALL_AUDIO,
            audio::STOP_CALL_AUDIO,
            audio::SET_ROUTE,
            audio::ROUTE,
            audio::HAND_TO_PERSON,
            audio::HAND_TO_KERNEL_VOICE,
            audio::FEEDBACK,
        ],
        Service::Camera => &[
            camera::LIST_CAMERAS,
            camera::SET_TORCH,
            camera::PREVIEW,
            camera::PHOTO,
            camera::VIDEO,
        ],
        Service::Sensors => &[sensors::PROXIMITY],
        Service::Power => &[power::BATTERY, power::BOOST],
        Service::Display => &[display::PANEL, display::BACKLIGHT, display::SET_BACKLIGHT],
        Service::Lock => &[lock::SCREEN, lock::WAKE],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_names_round_trip_and_reserved_names_are_not_services() {
        for service in Service::ALL {
            assert_eq!(Service::parse(service.as_str()), Some(service));
            assert_eq!(
                serde_json::to_value(service).unwrap(),
                serde_json::json!(service.as_str())
            );
        }
        for reserved in RESERVED_SERVICES {
            assert_eq!(Service::parse(reserved), None);
        }
    }

    #[test]
    fn wing_ratio_reads_the_first_cutout() {
        let panel = display::Panel {
            width_px: 1080,
            height_px: 2280,
            corner_radius_px: None,
            cutouts: vec![display::Cutout {
                left_px: 357,
                right_px: 723,
                top_px: 0,
                bottom_px: None,
            }],
        };
        let ratio = panel.wing_ratio().unwrap();
        assert!((ratio - 357.0 / 1080.0).abs() < 1e-9);
    }
}
