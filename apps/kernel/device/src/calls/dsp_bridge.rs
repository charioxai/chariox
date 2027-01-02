// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Call audio of a Qualcomm q6 phone. A device pack asks for it with `builtin:qcom-q6-dsp` and gives its names in
//! its `audio` data ([`DspProfile`]); the constants below are the values of the first such device (the OnePlus 6
//! with the call-audio modules of its BSP), kept until the pack serves this bridge itself.
//!
//! Cellular call audio never reaches the application processor: the modem talks to the audio DSP and the DSP to
//! the codec. The call-audio modules let the DSP copy the call to pseudo ports and mix a PCM into the uplink. For
//! the length of a call the bridge owns three front ends no UCM verb of the phone uses during a call:
//! MultiMedia6 records what the caller says, MultiMedia5 records what goes to the caller (the uplink, for echo
//! checks), MultiMedia4 plays into the uplink. It cuts the phone's microphone at the codec, so the caller hears
//! only what is played. The bridge asks callaudiod for call mode; a refusal is logged and shown on the call, and the call
//! goes on. At the end it puts back every control it changed.
//!
//! Where the call itself sounds is one switch of the DSP per output, and on a phone that has them the bridge is the only one
//! who moves it ([`DspVoiceOutputs`]). It plays on neither output: ear and loudspeaker belong to the phone's sound service,
//! each with its own front end, and everything there follows the call by the default output ([`super::call_output`]). It
//! writes no level either: that is the phone's volume program's (rows 2267 and 2270).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::alsa_bridge::AlsaCallBridge;
use super::bridge::{
    BridgeHandle, CallAudioBridge, CallAudioModeState, CallAudioUse, DEFAULT_CALL_SAMPLE_RATE_HZ,
};
use super::call_output::CallOutput;
use super::callaudiod::{CallAudioDaemon, CallAudioMode};
use super::mixer::{AlsaMixer, MixerValues};
use super::modem::validate_call_id;
use super::person_output::PersonCallOutput;
use super::speaker_profile::SpeakerProfileSwitcher;
use super::CallAudioSink;
use crate::error::DaemonError;
use crate::local::CallAudioRoute;

pub const CALL_SOUND_CARD: &str = "0";
/// MultiMedia6 capture: what the caller says.
pub const CALLER_CAPTURE_PCM: &str = "hw:0,5";
/// MultiMedia5 capture: cellular uplink (`VOICE_RECORD_TX`) used for level-only line proof.
pub const CALL_UPLINK_CAPTURE_PCM: &str = "hw:0,4";
/// MultiMedia4 playback: mixed into what the caller hears.
pub const CALL_PLAYBACK_PCM: &str = "hw:0,3";

/// The DSP switch that attaches `VOICE_PLAYBACK_TX` (`MultiMedia4`) to the active voice session.
pub const INCALL_PLAYBACK_SWITCH: &str = "VoiceMMode1 Incall Playback Switch";

/// The DSP records and plays in a call only while these are on (call-audio patch 0004 of the OnePlus 6 BSP).
pub const IN_CALL_SWITCHES: [&str; 3] = [
    "VoiceMMode1 Incall Record Downlink Switch",
    "VoiceMMode1 Incall Record Uplink Switch",
    INCALL_PLAYBACK_SWITCH,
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
        control: PLAYBACK_MIXER,
        front_end: 4,
    },
];

/// The mixer switch that feeds agent playback (`MultiMedia4`) into the cellular uplink.
pub const PLAYBACK_MIXER: &str = "VOICE_PLAYBACK_TX Audio Mixer MultiMedia4";

/// The switches of the call itself to the phone's two outputs.
pub const VOICE_EARPIECE: &str = "SLIMBUS_0_RX Voice Mixer VoiceMMode1";
pub const VOICE_SPEAKER: &str = "QUAT_MI2S_RX Voice Mixer VoiceMMode1";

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
    audio_use: CallAudioUse,
    route: CallAudioRoute,
    /// callaudiod can refuse microphone control even on a working DSP call.
    daemon_muted: bool,
    /// PipeWire/PulseAudio default source mute state before the call switched into Voice Call mode.
    pre_call_source_muted: Option<bool>,
    /// The card has the call's own switches: the bridge moves the call, not the card's profile.
    moves_itself: bool,
    /// True once `on_call_active` has observed this call reach `Active`.
    active: bool,
    /// Speaker output was switched while the call was still dialling/ringing (before `Active`),
    /// so `on_call_active` must reopen the voice path (`hw:0,6`) to drop any stale CVS handle.
    speaker_changed_before_active: bool,
    /// The agent's voice for the person, while an agent talks.
    person: Option<Arc<PersonCallOutput>>,
}

/// How often the microphone is given back to the person after a refused route change (row 2238).
const MICROPHONE_ATTEMPTS: usize = 3;

/// What a refused route change had already applied when it stopped.
struct RouteAttempt {
    muted: bool,
    speaker: bool,
    /// The call left its output; only then is there one to go back to.
    moved: bool,
    daemon_muted: bool,
}

/// The names a q6 DSP call audio path uses on one device: they come from the device pack's `audio` data
/// (`/usr/lib/chariox/devices/*.json`, `"data": {"audio": {"q6_dsp": {...}}}`). Every field left out keeps the
/// reference value of the first device this bridge was written for (the constants above).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DspProfile {
    pub card: String,
    pub capture_pcm: String,
    pub playback_pcm: String,
    pub in_call_switches: Vec<String>,
    pub routes: Vec<DspRoute>,
    pub mic_mux: String,
    pub mic_cut: String,
    /// The voice stream owner's reopen socket; `null` when the device has none.
    pub voice_stream_socket: Option<std::path::PathBuf>,
    /// The call's own switches to ear and loudspeaker; a card without them moves a call with its profile.
    pub voice_outputs: DspVoiceOutputs,
}

/// The DSP's one voice output. A write to either switch selects that output, whatever the value, so only the wanted one is
/// written, never "off" to the other.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DspVoiceOutputs {
    pub earpiece: String,
    pub speaker: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DspRoute {
    pub control: String,
    pub front_end: u8,
}

impl Default for DspProfile {
    fn default() -> Self {
        Self {
            card: CALL_SOUND_CARD.into(),
            capture_pcm: CALLER_CAPTURE_PCM.into(),
            playback_pcm: CALL_PLAYBACK_PCM.into(),
            in_call_switches: IN_CALL_SWITCHES.iter().map(|s| s.to_string()).collect(),
            routes: CALL_ROUTES
                .iter()
                .map(|route| DspRoute {
                    control: route.control.into(),
                    front_end: route.front_end,
                })
                .collect(),
            mic_mux: MIC_MUX.into(),
            mic_cut: MIC_CUT.into(),
            voice_stream_socket: Some(VOICE_STREAM_SOCKET.into()),
            voice_outputs: DspVoiceOutputs {
                earpiece: VOICE_EARPIECE.into(),
                speaker: VOICE_SPEAKER.into(),
            },
        }
    }
}

/// The voice stream owner of the reference device.
pub const VOICE_STREAM_SOCKET: &str = "/run/chariox-voice-stream/reopen";

pub struct DspCallBridge {
    profile: DspProfile,
    mixer: AlsaMixer,
    call_audio: CallAudioDaemon,
    speaker_profile: SpeakerProfileSwitcher,
    pub voice_socket: Option<std::path::PathBuf>,
    pub players: AlsaCallBridge,
    pub(super) output: CallOutput,
    active: Mutex<Option<ActiveCallAudio>>,
    /// Latest committed `(call_id, route)` readable without waiting on `active` during I/O
    /// (such as `reopen_voice()` in `recover_silent_uplink`, `on_call_active`, or `set_audio_route`).
    route_snapshot: Mutex<Option<(String, CallAudioRoute)>>,
    /// Monotonic count of successful `voice_stream::reopen` calls so uplink proof detects every
    /// real voice-path reopen even when the speaker bit flips on and back off while muted.
    voice_reopens: AtomicU64,
}

impl Default for DspCallBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl DspCallBridge {
    pub fn new() -> Self {
        Self::with_binaries("amixer", "busctl", "pactl")
    }

    /// The bridge a device pack asks for with `builtin:qcom-q6-dsp`, on the names of its `audio` data.
    pub fn with_profile(
        profile: DspProfile,
        voice_call_profiles: Option<super::speaker_profile::VoiceCallProfiles>,
    ) -> Self {
        let mut bridge = Self::with_binaries_and_profile("amixer", "busctl", "pactl", profile);
        if let Some(names) = voice_call_profiles {
            bridge.speaker_profile = bridge.speaker_profile.with_profiles(names);
        }
        bridge
    }

    pub fn with_binaries(
        amixer: impl Into<String>,
        busctl: impl Into<String>,
        pactl: impl Into<String>,
    ) -> Self {
        Self::with_binaries_and_profile(amixer, busctl, pactl, DspProfile::default())
    }

    pub fn with_binaries_and_profile(
        amixer: impl Into<String>,
        busctl: impl Into<String>,
        pactl: impl Into<String>,
        profile: DspProfile,
    ) -> Self {
        let pactl = pactl.into();
        Self {
            mixer: AlsaMixer::new(amixer, profile.card.clone()),
            call_audio: CallAudioDaemon::new(busctl),
            output: CallOutput::new(pactl.clone(), "pw-metadata"),
            speaker_profile: SpeakerProfileSwitcher::new(pactl),
            voice_socket: profile.voice_stream_socket.clone(),
            profile,
            players: AlsaCallBridge::new(),
            active: Mutex::new(None),
            route_snapshot: Mutex::new(None),
            voice_reopens: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<ActiveCallAudio>> {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_route_snapshot(&self, call_id: &str, route: CallAudioRoute) {
        *self
            .route_snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((call_id.to_string(), route));
    }

    fn clear_route_snapshot(&self, call_id: &str) {
        let mut guard = self
            .route_snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.as_ref().is_some_and(|(id, _)| id == call_id) {
            *guard = None;
        }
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

    fn take_over(&self, displaced: &[String], audio_use: CallAudioUse) -> Result<(), DaemonError> {
        // A person's call starts with the microphone live.
        if audio_use == CallAudioUse::KernelVoice {
            self.cut_microphone()?;
        }
        // Disconnect the other back ends while they still hold the front ends, then connect the pseudo ports.
        for control in displaced {
            self.mixer.set(control, OFF)?;
        }
        for route in &self.profile.routes {
            self.mixer.set(&route.control, ON)?;
        }
        for switch in &self.profile.in_call_switches {
            self.mixer.set(switch, ON)?;
        }
        Ok(())
    }

    /// Takes the phone's microphone off the line before the kernel's voice has the call; a cut that did not take is an
    /// error, never a call with an open microphone.
    fn cut_microphone(&self) -> Result<(), DaemonError> {
        self.put_microphone(self.profile.mic_cut.as_str())
            .map_err(|error| {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the phone's microphone could not be switched off",
                    serde_json::json!({ "error": error.to_string() }),
                );
                super::refuse(
                    super::MICROPHONE_STAYED_ON,
                    "The phone could not switch its microphone off.",
                    true,
                )
            })
    }

    /// Moves the call to the ear or the loudspeaker at the chip. The voice stream follows once it is opened again.
    fn move_call(&self, speaker: bool) -> Result<(), DaemonError> {
        let names = &self.profile.voice_outputs;
        let (wanted, left) = if speaker {
            (&names.speaker, &names.earpiece)
        } else {
            (&names.earpiece, &names.speaker)
        };
        self.mixer.set(wanted, ON)?;
        let now = self.mixer.read()?;
        if only_on(&now, wanted, left) {
            return Ok(());
        }
        Err(super::refuse(
            "calls_audio_speaker_unverified",
            format!(
                "The phone could not confirm {}. Try again.",
                if speaker {
                    "the loudspeaker"
                } else {
                    "the earpiece"
                }
            ),
            true,
        ))
    }

    /// Where the chip's two switches say a call is; `None` when they cannot be read or do not name one output.
    fn call_on_loudspeaker(&self) -> Option<bool> {
        let names = &self.profile.voice_outputs;
        let now = self.mixer.read().ok()?;
        match (
            only_on(&now, &names.speaker, &names.earpiece),
            only_on(&now, &names.earpiece, &names.speaker),
        ) {
            (true, _) => Some(true),
            (_, true) => Some(false),
            _ => None,
        }
    }

    /// Moves a call with the card's profile, on a card without the call's own switches. `moved` once the profile changed.
    fn move_profile(&self, speaker: bool, moved: &mut bool) -> Result<(), DaemonError> {
        let route = self.speaker_profile.set_speaker(speaker)?;
        *moved = true;
        // UCM can reopen the codec when replacing the endpoints.
        self.mixer
            .set(self.profile.mic_mux.as_str(), self.profile.mic_cut.as_str())?;
        self.speaker_profile.verify_speaker(&route, speaker)
    }

    /// The modem hears the codec directly. A successful MuteMic alone says nothing about
    /// that path, and changing speaker ports can reapply the UCM microphone route.
    fn set_microphone(&self, current: &ActiveCallAudio, muted: bool) -> Result<(), DaemonError> {
        let target: &str = if muted {
            self.profile.mic_cut.as_str()
        } else {
            &current.saved[self.profile.mic_mux.as_str()]
        };
        self.put_microphone(target)
    }

    fn put_microphone(&self, target: &str) -> Result<(), DaemonError> {
        self.mixer.set(self.profile.mic_mux.as_str(), target)?;
        if self
            .mixer
            .read()?
            .get(self.profile.mic_mux.as_str())
            .map(String::as_str)
            != Some(target)
        {
            return Err(super::refuse(
                "calls_audio_mic_unverified",
                "The phone could not confirm the microphone setting.",
                true,
            ));
        }
        Ok(())
    }

    /// Re-arms every in-call DSP switch (`off` then `on`) so q6voice cannot short-circuit on an
    /// unchanged cached boolean (`p->playback == enable`) after a pre-active reopen or session
    /// transition, and confirms every switch reads back `on`.
    fn rearm_in_call_switches(&self, call_id: &str) -> Result<(), DaemonError> {
        for switch in &self.profile.in_call_switches {
            self.mixer.set(switch, OFF)?;
        }
        for switch in &self.profile.in_call_switches {
            self.mixer.set(switch, ON)?;
        }
        let now = self.mixer.read()?;
        let not_running: Vec<&str> = self
            .profile
            .in_call_switches
            .iter()
            .map(String::as_str)
            .filter(|switch| now.get(*switch).map(String::as_str) != Some(ON))
            .collect();
        if !not_running.is_empty() {
            crate::logging::warn_with_fields(
                "calls.audio",
                "in-call DSP playback/record switches did not confirm running",
                serde_json::json!({
                    "modem_call_id": call_id,
                    "not_running": not_running,
                }),
            );
            return Err(super::refuse(
                "calls_audio_incall_unverified",
                format!(
                    "The phone could not confirm in-call audio switches: {}.",
                    not_running.join(", ")
                ),
                true,
            ));
        }
        Ok(())
    }

    // VoiceMMode1 reads the mixer ports when its second PCM opens. A new
    // PipeWire profile alone leaves the active DSP on the old ports.
    fn reopen_voice(&self) -> Result<(), DaemonError> {
        let Some(socket) = &self.voice_socket else {
            return Ok(());
        };
        match super::voice_stream::reopen(socket, super::voice_stream::REOPEN_LIMIT) {
            Ok(true) => {
                self.voice_reopens.fetch_add(1, Ordering::Release);
                Ok(())
            }
            outcome => {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the voice stream owner did not confirm both voice paths",
                    serde_json::json!({ "error": outcome.err().map(|error| error.to_string()) }),
                );
                Err(super::refuse(
                    "calls_audio_stream_failed",
                    "The phone could not open both voice paths. Try the earpiece again.",
                    true,
                ))
            }
        }
    }

    /// After a refused route change: cut the microphone first, put the voice path back on a
    /// route that works (never the loudspeaker on a failed return to the earpiece), reopen the
    /// microphone only when the person was talking and that path is confirmed, and record the
    /// route the phone is really in so every client sees it.
    fn settle_failed_route(
        &self,
        current: &mut ActiveCallAudio,
        previous: CallAudioRoute,
        attempt: RouteAttempt,
        error: DaemonError,
    ) -> DaemonError {
        let cut = self
            .mixer
            .set(self.profile.mic_mux.as_str(), self.profile.mic_cut.as_str())
            .is_ok();
        let mut speaker_now = previous.speaker;
        let mut path_ok = true;
        if attempt.moved {
            let target = if attempt.speaker {
                previous.speaker
            } else {
                false
            };
            let back = if current.moves_itself {
                self.move_call(target)
            } else {
                let _ = self.call_audio.enable_speaker(target);
                self.move_profile(target, &mut false)
            };
            let there = back.is_ok();
            path_ok = there
                && self
                    .mixer
                    .set(self.profile.mic_mux.as_str(), self.profile.mic_cut.as_str())
                    .is_ok()
                && self.reopen_voice().is_ok();
            // Report where the call really is; an unconfirmed output stays shown as the
            // loudspeaker so the person can turn it off again.
            speaker_now = if there {
                target
            } else {
                let shown = attempt.speaker || previous.speaker;
                if current.moves_itself {
                    self.call_on_loudspeaker().unwrap_or(shown)
                } else {
                    shown
                }
            };
        }
        let kernel_voice = current.audio_use == CallAudioUse::KernelVoice;
        if kernel_voice {
            let _ = self
                .mixer
                .set(PLAYBACK_MIXER, if previous.muted { OFF } else { ON });
        }
        // A refused loudspeaker never costs the person their voice (row 2238): if the person was
        // already talking, restore the codec microphone even when the voice-stream reopen failed.
        let microphone_back = kernel_voice
            || previous.muted
            || attempt.muted
            || (0..MICROPHONE_ATTEMPTS).any(|_| self.set_microphone(current, false).is_ok());
        // Mute is what the codec reads back on a person call, never what was intended: a cut that
        // did not take shows the microphone as open. On a kernel-voice call the handset mic stays
        // cut regardless, so keep the recorded mute flag.
        let muted_now = if kernel_voice {
            previous.muted
        } else {
            self.mixer
                .read()
                .ok()
                .and_then(|values| {
                    values
                        .get(self.profile.mic_mux.as_str())
                        .map(|value| value == self.profile.mic_cut.as_str())
                })
                .unwrap_or(false)
        };
        let mut daemon_muted = attempt.daemon_muted;
        // As in `set_audio_route`: where the bridge moves the call, the sound service is not asked.
        if !kernel_voice
            && !current.moves_itself
            && daemon_muted != muted_now
            && self.call_audio.mute_mic(muted_now).is_ok()
        {
            daemon_muted = muted_now;
        }
        current.route = CallAudioRoute {
            muted: muted_now,
            speaker: speaker_now,
        };
        self.set_route_snapshot(&current.call_id, current.route);
        current.daemon_muted = daemon_muted;
        if current.moves_itself && speaker_now != previous.speaker {
            self.output.follow(speaker_now);
        }
        if !cut || !path_ok || !microphone_back {
            return super::refuse(
                "calls_audio_not_restored",
                "The phone could not restore the previous audio settings. Check the speaker and microphone, then try again.",
                true,
            );
        }
        error
    }

    /// Puts back every saved control, then reads the mixer again: the call's end must leave it as it found it.
    fn give_back(&self, saved: &MixerValues, displaced: &[String]) -> Result<(), DaemonError> {
        let mut failures = Vec::new();
        let mut set = |control: &str, value: &str| {
            if let Err(error) = self.mixer.set(control, value) {
                failures.push(error.to_string());
            }
        };
        set(
            self.profile.mic_mux.as_str(),
            &saved[self.profile.mic_mux.as_str()],
        );
        for switch in &self.profile.in_call_switches {
            set(switch, &saved[switch.as_str()]);
        }
        for route in &self.profile.routes {
            if saved[route.control.as_str()] == OFF {
                // "off" only disconnects the path of the back end that holds the front end now; something may
                // have taken it meanwhile (a profile switch), so take it back first.
                set(&route.control, ON);
                set(&route.control, OFF);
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
fn plan(
    profile: &DspProfile,
    before: &MixerValues,
) -> Result<(MixerValues, Vec<String>), DaemonError> {
    let mut wanted: Vec<&str> = profile
        .in_call_switches
        .iter()
        .map(String::as_str)
        .collect();
    wanted.extend(profile.routes.iter().map(|route| route.control.as_str()));
    wanted.push(profile.mic_mux.as_str());
    let missing: Vec<&str> = wanted
        .iter()
        .copied()
        .filter(|control| !before.contains_key(*control))
        .collect();
    if !missing.is_empty() {
        return Err(super::refuse(
            "calls_audio_path_missing",
            format!(
                "This phone's sound driver has no in-call audio path (missing `{}`): install the device's \
                 call-audio modules and restart the phone.",
                missing.join("`, `")
            ),
            false,
        ));
    }
    let displaced: Vec<String> = before
        .iter()
        .filter(|(control, value)| {
            value.as_str() == ON
                && profile.routes.iter().any(|route| {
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

/// The first of two switches is on and the second off.
fn only_on(values: &MixerValues, on: &str, off: &str) -> bool {
    let is = |control: &str, value: &str| values.get(control).map(String::as_str) == Some(value);
    is(on, ON) && is(off, OFF)
}

/// q6routing names a capture route `MultiMediaN Mixer <back end>` and a playback route `<back end> [Audio ]Mixer
/// MultiMediaN`.
fn routes_front_end(control: &str, front_end: u8) -> bool {
    control.starts_with(&format!("MultiMedia{front_end} Mixer "))
        || (control.contains(" Mixer ") && control.ends_with(&format!(" MultiMedia{front_end}")))
}

impl DspCallBridge {
    /// Opens the phone's sound-service output (`Voice_Call__Earpiece__sink` / `Voice_Call__Speaker__sink`)
    /// for the active call while `moves_itself` holds.
    fn open_person_output_for(
        &self,
        handle: &BridgeHandle,
        required_use: Option<CallAudioUse>,
    ) -> Option<Arc<dyn CallAudioSink>> {
        let mut active = self.lock();
        let current = active
            .as_mut()
            .filter(|current| {
                current.call_id == handle.call_id
                    && required_use.is_none_or(|wanted| current.audio_use == wanted)
            })
            .filter(|current| current.moves_itself)?;
        let config = match self.players.sound_service_streams(handle) {
            Ok(config) => config,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the person does not hear the agent on the phone",
                    serde_json::json!({ "modem_call_id": current.call_id, "error": error.to_string() }),
                );
                return None;
            }
        };
        let person = Arc::new(PersonCallOutput::new(config, &current.call_id));
        if let Some(earlier) = current.person.replace(Arc::clone(&person)) {
            earlier.end();
        }
        Some(person)
    }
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
        let idle = self.mixer.read()?;
        plan(&self.profile, &idle)?;
        let names = &self.profile.voice_outputs;
        let moves_itself = idle.contains_key(&names.earpiece) && idle.contains_key(&names.speaker);
        // Where the bridge moves the call, the codec alone is its microphone; the sound service's is not asked.
        let source_muted = || {
            (!moves_itself)
                .then(|| self.speaker_profile.default_source_muted().ok())
                .flatten()
        };
        let pre_call_source_muted = source_muted();
        let call_audio_mode = match self.ask_call_audio(call_id, CallAudioMode::Call) {
            Ok(()) => CallAudioModeState::Call,
            Err(reason) => CallAudioModeState::AudioModeRefused { reason },
        };
        // Saved after the switch to call mode: the "Voice Call" verb sets the controls it owns.
        let (saved, displaced) = match self.mixer.read().and_then(|now| plan(&self.profile, &now)) {
            Ok(planned) => planned,
            Err(error) => {
                let _ = self.ask_call_audio(call_id, CallAudioMode::Default);
                if let Some(was_muted) = pre_call_source_muted {
                    let _ = self.speaker_profile.restore_default_source_muted(was_muted);
                }
                return Err(error);
            }
        };
        if let Err(error) = self.take_over(&displaced, audio_use) {
            let _ = self.give_back(&saved, &displaced);
            let _ = self.ask_call_audio(call_id, CallAudioMode::Default);
            if let Some(was_muted) = pre_call_source_muted {
                let _ = self.speaker_profile.restore_default_source_muted(was_muted);
            }
            return Err(error);
        }
        if audio_use == CallAudioUse::Person
            && (pre_call_source_muted == Some(true) || source_muted() == Some(true))
        {
            crate::logging::warn_with_fields(
                "calls.audio",
                "default audio source is muted when call started",
                serde_json::json!({ "modem_call_id": call_id }),
            );
        }
        if moves_itself {
            // The call's sound profile starts it at the ear.
            self.output.follow(false);
        }
        *active = Some(ActiveCallAudio {
            call_id: call_id.to_string(),
            saved,
            displaced,
            audio_use,
            route: CallAudioRoute::default(),
            daemon_muted: false,
            pre_call_source_muted,
            moves_itself,
            active: false,
            speaker_changed_before_active: false,
            person: None,
        });
        self.set_route_snapshot(call_id, CallAudioRoute::default());
        Ok(BridgeHandle {
            call_id: call_id.to_string(),
            playback_target: self.profile.playback_pcm.clone(),
            capture_source: self.profile.capture_pcm.clone(),
            sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
            channels: 1,
            call_audio_mode,
            audio_use,
        })
    }

    fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let mut active = self.lock();
        let Some(mut current) = active.take_if(|current| current.call_id == call_id) else {
            return Ok(());
        };
        self.clear_route_snapshot(call_id);
        if let Some(person) = current.person.take() {
            person.end();
        }
        let speaker = match (current.route.speaker, current.moves_itself) {
            (false, _) => Ok(()),
            (true, true) => self.move_call(false),
            (true, false) => self.call_audio.enable_speaker(false),
        };
        let mic = if current.daemon_muted {
            self.call_audio.mute_mic(false)
        } else {
            Ok(())
        };
        let restored = self.give_back(&current.saved, &current.displaced);
        let _ = self.ask_call_audio(call_id, CallAudioMode::Default);
        self.output.rest();
        // After switching back to HiFi, avoid leaving built-in dictation pinned to the far-side
        // top noise-cancellation mic (`HiFi__Mic2__source`) when the mouth-facing bottom mic
        // (`HiFi__Mic1__source`) is available on the same card. External mics are untouched.
        if let Ok(Some(selected)) = self.speaker_profile.restore_hifi_speech_source() {
            crate::logging::info_with_fields(
                "calls.audio",
                "restored HiFi bottom microphone as default audio source after call end",
                serde_json::json!({
                    "modem_call_id": call_id,
                    "source": selected,
                }),
            );
        }
        // Restore the pre-call PipeWire default source mute state AFTER switching back to Default
        // (HiFi), because callaudiod's MuteMic can persist Mic2 "mute": true in WirePlumber across
        // profile switches. Never leave an originally unmuted mic muted after hangup; if the mic
        // started muted and the call never touched mute (e.g. the user explicitly unmuted it via
        // Device.sound during the call), preserve their explicit unmute.
        let target_source_muted = match current.pre_call_source_muted {
            _ if current.moves_itself => None,
            Some(false) => Some(false),
            Some(true) if current.daemon_muted || current.route.muted => Some(true),
            Some(true) => None,
            None if current.daemon_muted || current.route.muted => Some(false),
            None => None,
        };
        if let Some(target_muted) = target_source_muted {
            if let Err(error) = self
                .speaker_profile
                .restore_default_source_muted(target_muted)
            {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the default audio source mute state was not restored after call end",
                    serde_json::json!({
                        "modem_call_id": call_id,
                        "target_muted": target_muted,
                        "error": error.to_string(),
                    }),
                );
            }
        }
        if mic.is_err() || speaker.is_err() {
            crate::logging::info_with_fields(
                "calls.audio",
                "the end-of-call reset was refused",
                serde_json::json!({ "modem_call_id": call_id, "mic_refused": mic.is_err(), "speaker_refused": speaker.is_err() }),
            );
        }
        restored
    }

    fn audio_route(&self, call_id: &str) -> Option<CallAudioRoute> {
        self.route_snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .filter(|(id, _)| id == call_id)
            .map(|(_, route)| *route)
    }

    fn on_call_active(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let (reopen_needed, speaker) = {
            let mut active = self.lock();
            let Some(current) = active.as_mut().filter(|current| current.call_id == call_id) else {
                return Ok(());
            };
            current.active = true;
            let reopen_needed = std::mem::take(&mut current.speaker_changed_before_active);
            (reopen_needed, current.route.speaker)
        };
        let mut reopen_err = None;
        if reopen_needed {
            let started = std::time::Instant::now();
            match self.reopen_voice() {
                Ok(()) => {
                    crate::logging::info_with_fields(
                        "calls.audio",
                        "reopened voice path at pick-up after pre-active speaker change",
                        serde_json::json!({
                            "modem_call_id": call_id,
                            "speaker": speaker,
                            "gap_ms": started.elapsed().as_millis() as u64,
                        }),
                    );
                }
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "calls.audio",
                        "voice path reopen at pick-up failed; continuing with in-call switch re-arm",
                        serde_json::json!({
                            "modem_call_id": call_id,
                            "speaker": speaker,
                            "gap_ms": started.elapsed().as_millis() as u64,
                            "error": error.to_string(),
                        }),
                    );
                    reopen_err = Some(error);
                }
            }
        }
        // Re-check call state and hold `active` across the post-reopen mixer writes: if the person
        // took over or ended the call while reopen was in flight, do not touch the mixer; otherwise
        // serialize re-arm against concurrent `hand_over`/`stop_bridge`/`set_audio_route`.
        {
            let active = self.lock();
            let Some(wanted) = active.as_ref().and_then(|current| {
                (current.call_id == call_id && current.audio_use == CallAudioUse::KernelVoice)
                    .then_some(if current.route.muted { OFF } else { ON })
            }) else {
                return Ok(());
            };
            self.rearm_in_call_switches(call_id)?;
            self.mixer.set(PLAYBACK_MIXER, wanted)?;
            if self.mixer.read()?.get(PLAYBACK_MIXER).map(String::as_str) != Some(wanted) {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "in-call playback mixer did not confirm after call became active",
                    serde_json::json!({ "modem_call_id": call_id, "wanted": wanted }),
                );
                return Err(super::refuse(
                    "calls_audio_incall_unverified",
                    "The phone could not confirm the in-call playback mixer.",
                    true,
                ));
            }
        }
        if let Some(error) = reopen_err {
            return Err(error);
        }
        Ok(())
    }

    fn recover_silent_uplink(&self, call_id: &str) -> Result<bool, DaemonError> {
        validate_call_id(call_id)?;
        let speaker = {
            let active = self.lock();
            let Some(current) = active.as_ref().filter(|current| {
                current.call_id == call_id
                    && current.audio_use == CallAudioUse::KernelVoice
                    && !current.route.muted
            }) else {
                return Ok(false);
            };
            current.route.speaker
        };
        let started = std::time::Instant::now();
        self.reopen_voice()?;
        // Re-check call state and hold `active` across the post-reopen mixer writes: if the person
        // took over, muted, or ended the call while reopen was in flight, do not touch the mixer;
        // otherwise serialize re-arm against concurrent `hand_over`/`stop_bridge`/`set_audio_route`.
        {
            let active = self.lock();
            let still_active_kernel_voice = active.as_ref().is_some_and(|current| {
                current.call_id == call_id
                    && current.audio_use == CallAudioUse::KernelVoice
                    && !current.route.muted
            });
            if !still_active_kernel_voice {
                return Ok(false);
            }
            self.rearm_in_call_switches(call_id)?;
            self.mixer.set(PLAYBACK_MIXER, ON)?;
            if self.mixer.read()?.get(PLAYBACK_MIXER).map(String::as_str) != Some(ON) {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "in-call playback mixer did not confirm after silent uplink reopen",
                    serde_json::json!({ "modem_call_id": call_id }),
                );
                return Err(super::refuse(
                    "calls_audio_incall_unverified",
                    "The phone could not confirm the in-call playback mixer.",
                    true,
                ));
            }
        }
        crate::logging::info_with_fields(
            "calls.audio",
            "reopened voice path after silent uplink",
            serde_json::json!({
                "modem_call_id": call_id,
                "speaker": speaker,
                "gap_ms": started.elapsed().as_millis() as u64,
            }),
        );
        Ok(true)
    }

    fn uplink_proof_device(&self, call_id: &str) -> Option<(String, String)> {
        let active = self.lock();
        let current = active
            .as_ref()
            .filter(|current| current.call_id == call_id)?;
        if current.audio_use != CallAudioUse::KernelVoice {
            return None;
        }
        let uplink_pcm = format!("hw:{},4", self.profile.card);
        Some((self.players.arecord_binary().to_string(), uplink_pcm))
    }

    fn voice_reopen_count(&self, _call_id: &str) -> u64 {
        self.voice_reopens.load(Ordering::Acquire)
    }

    fn hand_to_person(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let mut active = self.lock();
        let current = active
            .as_mut()
            .filter(|current| current.call_id == call_id)
            .ok_or_else(|| {
                super::refuse(
                    "calls_bridge_inactive",
                    format!("Call `{call_id}` has no call audio on this phone."),
                    false,
                )
            })?;
        // The agent falls silent on the phone before the microphone can carry it to the caller.
        if let Some(person) = current.person.take() {
            person.end();
        }
        // Reconcile callaudiod's mic mute state when returning to a person call: a call muted on
        // the phone (daemon_muted = true) and later unmuted while in KernelVoice must unmute
        // callaudiod before reopening the handset mic, and a call muted remotely must sync mute.
        if !current.route.muted && current.daemon_muted {
            self.call_audio.mute_mic(false)?;
            current.daemon_muted = false;
        } else if current.route.muted
            && !current.moves_itself
            && !current.daemon_muted
            && self.call_audio.mute_mic(true).is_ok()
        {
            current.daemon_muted = true;
        }
        // Restore the "Voice Call" verb's live microphone unless the person muted before taking over.
        let target = if current.route.muted {
            self.profile.mic_cut.as_str()
        } else {
            &current.saved[self.profile.mic_mux.as_str()]
        };
        self.mixer.set(self.profile.mic_mux.as_str(), target)?;
        current.audio_use = CallAudioUse::Person;
        Ok(())
    }

    fn hand_to_kernel_voice(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let mut active = self.lock();
        let current = active
            .as_mut()
            .filter(|current| current.call_id == call_id)
            .ok_or_else(|| {
                super::refuse(
                    "calls_bridge_inactive",
                    format!("Call `{call_id}` has no call audio on this phone."),
                    false,
                )
            })?;
        if let Err(error) = self.cut_microphone() {
            // The person keeps the call, and with it the microphone as they had it.
            let _ = self.set_microphone(current, current.route.muted);
            return Err(error);
        }
        self.mixer
            .set(PLAYBACK_MIXER, if current.route.muted { OFF } else { ON })?;
        current.audio_use = CallAudioUse::KernelVoice;
        Ok(())
    }

    fn open_person_output(&self, handle: &BridgeHandle) -> Option<Arc<dyn CallAudioSink>> {
        // The person may have taken the call over while the agent's voice was opening.
        self.open_person_output_for(handle, Some(CallAudioUse::KernelVoice))
    }

    fn plays_end_tones(&self) -> bool {
        self.lock()
            .as_ref()
            .is_some_and(|current| current.moves_itself)
    }

    fn play_end_tones(&self, call_id: &str) {
        let started = std::time::Instant::now();
        let handle = BridgeHandle {
            call_id: call_id.to_string(),
            playback_target: self.profile.playback_pcm.clone(),
            capture_source: self.profile.capture_pcm.clone(),
            sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
            channels: 1,
            call_audio_mode: CallAudioModeState::Call,
            audio_use: CallAudioUse::Person,
        };
        let Some(person) = self.open_person_output_for(&handle, None) else {
            return;
        };
        let _ = person.write_16khz_pcm(&super::end_tones::pcm());
        let _ = person.finish_turn_playback();
        // Waits until the sound-service player drains the tones before call mode closes.
        let _ = person.reset_finished_playback();
        crate::logging::info_with_fields(
            "calls.audio",
            "end tones played",
            serde_json::json!({
                "modem_call_id": call_id,
                "ms": started.elapsed().as_millis() as u64,
            }),
        );
    }

    fn set_audio_route(
        &self,
        call_id: &str,
        muted: bool,
        speaker: bool,
    ) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let mut active = self.lock();
        let current = active
            .as_mut()
            .filter(|current| current.call_id == call_id)
            .ok_or_else(|| {
                super::refuse(
                    "calls_bridge_inactive",
                    format!("Call `{call_id}` has no call audio on this phone."),
                    false,
                )
            })?;
        let previous = current.route;
        let switching = speaker != previous.speaker;
        let kernel_voice = current.audio_use == CallAudioUse::KernelVoice;
        let mut daemon_muted = current.daemon_muted;
        let mut moved = false;
        let result = (|| {
            // Cut the uplink before waiting on the shell. While the voice path moves it stays cut:
            // the microphone opens again only after the new path is confirmed (and never while the
            // kernel voice or a remote client holds the uplink).
            if (kernel_voice || muted || switching) && !previous.muted {
                self.mixer
                    .set(self.profile.mic_mux.as_str(), self.profile.mic_cut.as_str())?;
            }
            // Where the bridge moves the call the cut above is the mute: the sound service is not asked, it may hang.
            let ask_shell = !kernel_voice && !current.moves_itself;
            if ask_shell && muted && !previous.muted && !daemon_muted {
                match self.call_audio.mute_mic(true) {
                    Ok(()) => daemon_muted = true,
                    // We can still cut the codec without the shell.
                    Err(_) => crate::logging::info_with_fields(
                        "calls.audio",
                        "callaudiod refused mute, applying the codec cut",
                        serde_json::json!({ "modem_call_id": call_id }),
                    ),
                }
            }
            if switching {
                if current.moves_itself {
                    moved = true;
                    self.move_call(speaker)?;
                } else {
                    // The daemon can reselect Earpiece while updating its volume route.
                    // Let it finish first, then make the UCM profile the final writer.
                    if let Err(error) = self.call_audio.enable_speaker(speaker) {
                        crate::logging::info_with_fields(
                            "calls.audio",
                            "callaudiod refused EnableSpeaker, selecting the card profile directly",
                            serde_json::json!({
                                "modem_call_id": call_id,
                                "speaker": speaker,
                                "error": error.to_string(),
                            }),
                        );
                    }
                    self.move_profile(speaker, &mut moved)?;
                }
                self.reopen_voice()?;
                self.rearm_in_call_switches(call_id)?;
            }
            if kernel_voice {
                // Agent / remote-audio calls keep the handset microphone cut at the codec so
                // loudspeaker playback cannot feed back into the cellular uplink, and Mute
                // silences agent uplink playback at the DSP while pre-arming handset mute for
                // Take Over.
                self.set_microphone(current, true)?;
                self.mixer.set(PLAYBACK_MIXER, if muted { OFF } else { ON })
            } else {
                // If the shell did mute, both paths must be open before we report an unmute.
                if !muted && previous.muted && daemon_muted {
                    self.call_audio.mute_mic(false)?;
                    daemon_muted = false;
                }
                if ask_shell
                    && !muted
                    && self.speaker_profile.default_source_muted().ok() == Some(true)
                {
                    if self.call_audio.mute_mic(false).is_ok() {
                        daemon_muted = false;
                    }
                    if self
                        .speaker_profile
                        .set_default_source_muted(false)
                        .is_err()
                        || self.speaker_profile.default_source_muted().ok() == Some(true)
                    {
                        return Err(super::refuse(
                            "calls_mic_muted",
                            "Microphone is muted. Unmute it, then try again.",
                            true,
                        ));
                    }
                }
                self.set_microphone(current, muted)
            }
        })();
        if let Err(error) = result {
            return Err(self.settle_failed_route(
                current,
                previous,
                RouteAttempt {
                    muted,
                    speaker,
                    moved,
                    daemon_muted,
                },
                error,
            ));
        }
        current.route = CallAudioRoute { muted, speaker };
        self.set_route_snapshot(call_id, current.route);
        current.daemon_muted = daemon_muted;
        if switching && !current.active {
            current.speaker_changed_before_active = true;
        }
        if switching && current.moves_itself {
            self.output.follow(speaker);
        }
        Ok(())
    }
}
