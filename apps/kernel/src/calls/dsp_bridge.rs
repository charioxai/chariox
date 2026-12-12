//! Call audio of a Qualcomm q6 phone (OnePlus 6 with the call-audio modules of `devices/oneplus6`).
//!
//! Cellular call audio never reaches the application processor: the modem talks to the audio DSP and the DSP to
//! the codec. The call-audio modules let the DSP copy the call to pseudo ports and mix a PCM into the uplink. For
//! the length of a call the bridge owns three front ends no UCM verb of the phone uses during a call:
//! MultiMedia6 records what the caller says, MultiMedia5 records what goes to the caller (the uplink, for echo
//! checks), MultiMedia4 plays into the uplink. It cuts the phone's microphone at the codec, so the caller hears
//! only what is played, and asks callaudiod for call mode; a refusal is logged and shown on the call, and the call
//! goes on. At the end it puts back every control it changed.

use std::sync::{Mutex, MutexGuard};

use super::bridge::{
    BridgeHandle, CallAudioBridge, CallAudioModeState, CallAudioUse, DEFAULT_CALL_SAMPLE_RATE_HZ,
};
use super::callaudiod::{CallAudioDaemon, CallAudioMode};
use super::mixer::{AlsaMixer, MixerValues};
use super::modem::validate_call_id;
use crate::error::DaemonError;

pub const CALL_SOUND_CARD: &str = "0";
/// MultiMedia6 capture: what the caller says.
pub const CALLER_CAPTURE_PCM: &str = "hw:0,5";
/// MultiMedia4 playback: mixed into what the caller hears.
pub const CALL_PLAYBACK_PCM: &str = "hw:0,3";

/// The DSP records and plays in a call only while these are on (patch 0004 of `devices/oneplus6`).
pub const IN_CALL_SWITCHES: [&str; 3] = [
    "VoiceMMode1 Incall Record Downlink Switch",
    "VoiceMMode1 Incall Record Uplink Switch",
    "VoiceMMode1 Incall Playback Switch",
];

/// A route of a pseudo port and the front end it takes.
pub struct CallRoute {
    pub control: &'static str,
    pub front_end: u8,
}

pub const CALL_ROUTES: [CallRoute; 3] = [
    CallRoute {
        control: "MultiMedia6 Mixer VOICE_RECORD_RX",
        front_end: 6,
    },
    CallRoute {
        control: "MultiMedia5 Mixer VOICE_RECORD_TX",
        front_end: 5,
    },
    CallRoute {
        control: "VOICE_PLAYBACK_TX Audio Mixer MultiMedia4",
        front_end: 4,
    },
];

/// The codec channel of the bottom microphone, the one the UCM "Voice Call" verb sends to the modem.
pub const MIC_MUX: &str = "CDC_IF TX7 MUX";
pub const MIC_CUT: &str = "ZERO";

const ON: &str = "on";
const OFF: &str = "off";

struct ActiveCallAudio {
    call_id: String,
    /// Every control the bridge changes, as it was when the call started.
    saved: MixerValues,
    /// Other back ends that held one of the bridge's front ends: q6routing keeps one back end per front end.
    displaced: Vec<String>,
}

pub struct DspCallBridge {
    mixer: AlsaMixer,
    call_audio: CallAudioDaemon,
    active: Mutex<Option<ActiveCallAudio>>,
}

impl Default for DspCallBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl DspCallBridge {
    pub fn new() -> Self {
        Self::with_binaries("amixer", "busctl")
    }

    pub fn with_binaries(amixer: impl Into<String>, busctl: impl Into<String>) -> Self {
        Self {
            mixer: AlsaMixer::new(amixer, CALL_SOUND_CARD),
            call_audio: CallAudioDaemon::new(busctl),
            active: Mutex::new(None),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<ActiveCallAudio>> {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Asks callaudiod for a mode. Its answer does not decide the call: the DSP routes carry the bridge's audio
    /// without it. A refusal is logged and its reason returned.
    fn ask_call_audio(&self, call_id: &str, mode: CallAudioMode) -> Result<(), String> {
        self.call_audio.select_mode(mode).map_err(|error| {
            let reason = error.to_string();
            crate::logging::warn_with_fields(
                "calls.audio",
                "callaudiod did not switch the call audio mode",
                serde_json::json!({
                    "call_id": call_id,
                    "mode": format!("{mode:?}"),
                    "error": reason,
                }),
            );
            reason
        })
    }

    fn take_over(
        &self,
        saved: &MixerValues,
        displaced: &[String],
        audio_use: CallAudioUse,
    ) -> Result<(), DaemonError> {
        // Disconnect the other back ends while they still hold the front ends, then connect the pseudo ports.
        for control in displaced {
            self.mixer.set(control, OFF)?;
        }
        for route in &CALL_ROUTES {
            self.mixer.set(route.control, ON)?;
        }
        for switch in IN_CALL_SWITCHES {
            self.mixer.set(switch, ON)?;
        }
        // The person talks through the phone's own microphone; only the kernel's call voice cuts it.
        if audio_use == CallAudioUse::KernelVoice
            && saved.get(MIC_MUX).map(String::as_str) != Some(MIC_CUT)
        {
            self.mixer.set(MIC_MUX, MIC_CUT)?;
        }
        Ok(())
    }

    /// Puts back every saved control, then reads the mixer again: the call's end must leave it as it found it.
    fn give_back(&self, saved: &MixerValues, displaced: &[String]) -> Result<(), DaemonError> {
        let mut failures = Vec::new();
        let mut set = |control: &str, value: &str| {
            if let Err(error) = self.mixer.set(control, value) {
                failures.push(error.to_string());
            }
        };
        set(MIC_MUX, &saved[MIC_MUX]);
        for switch in IN_CALL_SWITCHES {
            set(switch, &saved[switch]);
        }
        for route in &CALL_ROUTES {
            if saved[route.control] == OFF {
                // "off" only disconnects the path of the back end that holds the front end now; something may
                // have taken it meanwhile (a profile switch), so take it back first.
                set(route.control, ON);
                set(route.control, OFF);
            }
        }
        for control in displaced {
            set(control, ON);
        }
        let after = self.mixer.read()?;
        let changed: Vec<String> = saved
            .iter()
            .filter(|(control, value)| after.get(*control) != Some(value))
            .map(|(control, value)| {
                format!(
                    "{control} is {} (was {value})",
                    after.get(control).map_or("missing", String::as_str)
                )
            })
            .collect();
        if failures.is_empty() && changed.is_empty() {
            return Ok(());
        }
        Err(super::refuse(
            "calls_audio_not_restored",
            format!(
                "The call's audio routes were not all put back: {}. Normal sound may be wrong until the phone \
                 restarts.",
                failures.into_iter().chain(changed).collect::<Vec<_>>().join("; ")
            ),
            false,
        ))
    }
}

/// The controls the bridge changes and the other routes that hold its front ends.
fn plan(before: &MixerValues) -> Result<(MixerValues, Vec<String>), DaemonError> {
    let mut wanted: Vec<&str> = IN_CALL_SWITCHES.to_vec();
    wanted.extend(CALL_ROUTES.iter().map(|route| route.control));
    wanted.push(MIC_MUX);
    let missing: Vec<&str> = wanted
        .iter()
        .copied()
        .filter(|control| !before.contains_key(*control))
        .collect();
    if !missing.is_empty() {
        return Err(super::refuse(
            "calls_audio_path_missing",
            format!(
                "This phone's sound driver has no in-call audio path (missing `{}`): install the call-audio \
                 modules (devices/oneplus6) and restart the phone.",
                missing.join("`, `")
            ),
            false,
        ));
    }
    let displaced: Vec<String> = before
        .iter()
        .filter(|(control, value)| {
            value.as_str() == ON
                && CALL_ROUTES.iter().any(|route| {
                    route.control != control.as_str() && routes_front_end(control, route.front_end)
                })
        })
        .map(|(control, _)| control.clone())
        .collect();
    let mut saved = MixerValues::new();
    for control in wanted
        .iter()
        .copied()
        .chain(displaced.iter().map(String::as_str))
    {
        saved.insert(control.to_string(), before[control].clone());
    }
    Ok((saved, displaced))
}

/// q6routing names a capture route `MultiMediaN Mixer <back end>` and a playback route `<back end> [Audio ]Mixer
/// MultiMediaN`.
fn routes_front_end(control: &str, front_end: u8) -> bool {
    control.starts_with(&format!("MultiMedia{front_end} Mixer "))
        || (control.contains(" Mixer ") && control.ends_with(&format!(" MultiMedia{front_end}")))
}

impl CallAudioBridge for DspCallBridge {
    fn start_bridge(
        &self,
        call_id: &str,
        audio_use: CallAudioUse,
    ) -> Result<BridgeHandle, DaemonError> {
        validate_call_id(call_id)?;
        let mut active = self.lock();
        if let Some(current) = active.as_ref() {
            return Err(super::refuse(
                "calls_bridge_already_active",
                format!(
                    "The phone's call audio is in use by call `{}`.",
                    current.call_id
                ),
                false,
            ));
        }
        // Checked before anything changes: a phone without the modules keeps its state.
        plan(&self.mixer.read()?)?;
        let call_audio_mode = match self.ask_call_audio(call_id, CallAudioMode::Call) {
            Ok(()) => CallAudioModeState::Call,
            Err(reason) => CallAudioModeState::AudioModeRefused { reason },
        };
        // Saved after the switch to call mode: the "Voice Call" verb sets the controls it owns.
        let (saved, displaced) = match self.mixer.read().and_then(|now| plan(&now)) {
            Ok(planned) => planned,
            Err(error) => {
                let _ = self.ask_call_audio(call_id, CallAudioMode::Default);
                return Err(error);
            }
        };
        if let Err(error) = self.take_over(&saved, &displaced, audio_use) {
            let _ = self.give_back(&saved, &displaced);
            let _ = self.ask_call_audio(call_id, CallAudioMode::Default);
            return Err(error);
        }
        *active = Some(ActiveCallAudio {
            call_id: call_id.to_string(),
            saved,
            displaced,
        });
        Ok(BridgeHandle {
            call_id: call_id.to_string(),
            playback_target: CALL_PLAYBACK_PCM.to_string(),
            capture_source: CALLER_CAPTURE_PCM.to_string(),
            sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
            channels: 1,
            call_audio_mode,
            audio_use,
        })
    }

    fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let mut active = self.lock();
        let Some(ActiveCallAudio {
            saved, displaced, ..
        }) = active.take_if(|current| current.call_id == call_id)
        else {
            return Ok(());
        };
        let restored = self.give_back(&saved, &displaced);
        let _ = self.ask_call_audio(call_id, CallAudioMode::Default);
        restored
    }

    fn hand_to_person(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let active = self.lock();
        let current = active
            .as_ref()
            .filter(|current| current.call_id == call_id)
            .ok_or_else(|| {
                super::refuse(
                    "calls_bridge_inactive",
                    format!("Call `{call_id}` has no call audio on this phone."),
                    false,
                )
            })?;
        // The microphone as it was when the call started: the "Voice Call" verb's live microphone.
        self.mixer.set(MIC_MUX, &current.saved[MIC_MUX])
    }

    fn hand_to_kernel_voice(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let active = self.lock();
        let current = active
            .as_ref()
            .filter(|current| current.call_id == call_id)
            .ok_or_else(|| {
                super::refuse(
                    "calls_bridge_inactive",
                    format!("Call `{call_id}` has no call audio on this phone."),
                    false,
                )
            })?;
        if current.saved.get(MIC_MUX).map(String::as_str) != Some(MIC_CUT) {
            self.mixer.set(MIC_MUX, MIC_CUT)?;
        }
        Ok(())
    }

    fn set_audio_route(
        &self,
        call_id: &str,
        muted: bool,
        speaker: bool,
    ) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        if self
            .lock()
            .as_ref()
            .is_none_or(|current| current.call_id != call_id)
        {
            return Err(super::refuse(
                "calls_bridge_inactive",
                format!("Call `{call_id}` has no call audio on this phone."),
                false,
            ));
        }
        self.call_audio.mute_mic(muted)?;
        self.call_audio.enable_speaker(speaker)
    }
}
