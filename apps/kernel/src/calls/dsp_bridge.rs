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
//! only what is played. While an agent talks, the sound server's call sink (MultiMedia1) plays its voice on the
//! earpiece or the loudspeaker as well, beside the caller, so the person hears both. The bridge asks callaudiod for call mode; a refusal is logged and shown on the call, and the call
//! goes on. At the end it puts back every control it changed.

use std::sync::{Arc, Mutex, MutexGuard};

use super::alsa_bridge::AlsaCallBridge;
use super::bridge::{
    BridgeHandle, CallAudioBridge, CallAudioModeState, CallAudioUse, DEFAULT_CALL_SAMPLE_RATE_HZ,
};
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
/// MultiMedia4 playback: mixed into what the caller hears.
pub const CALL_PLAYBACK_PCM: &str = "hw:0,3";

/// The DSP records and plays in a call only while these are on (call-audio patch 0004 of the OnePlus 6 BSP).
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
        control: PLAYBACK_MIXER,
        front_end: 4,
    },
];

/// The mixer switch that feeds agent playback (`MultiMedia4`) into the cellular uplink.
pub const PLAYBACK_MIXER: &str = "VOICE_PLAYBACK_TX Audio Mixer MultiMedia4";

/// The two outputs of the sound server's own call sound: MultiMedia1 is the PCM of every "Voice Call" sink. Only the
/// sound server opens it. Before Linux 6.12.64 q6adm closes an output in the DSP with the first of its streams and keeps
/// its dead entry, so two owners of one output silence every later stream, the caller's too, until the phone restarts.
pub const PERSON_EARPIECE: &str = "SLIMBUS_0_RX Audio Mixer MultiMedia1";
pub const PERSON_SPEAKER: &str = "QUAT_MI2S_RX Audio Mixer MultiMedia1";

/// The two outputs of the call itself. The chip has exactly one, and a write to either SELECTS it whatever the value,
/// "off" too (q6voice_put_mixer; seen on the phone, row 2238): only "on" is ever written, to the wanted one.
pub const VOICE_EARPIECE: &str = "SLIMBUS_0_RX Voice Mixer VoiceMMode1";
pub const VOICE_SPEAKER: &str = "QUAT_MI2S_RX Voice Mixer VoiceMMode1";
/// What the phone's sound profile sets besides to make the loudspeaker sound: at its quietest, until the phone's volume
/// program gives it the call's level.
pub const VOICE_SPEAKER_LEVELS: [&str; 2] = ["Speaker Volume", "Digital Volume"];
pub const VOICE_SPEAKER_AMP: &str = "Amp DSP Switch";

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
    /// The call's own outputs as they were before the loudspeaker first came on.
    voice_outputs: Option<MixerValues>,
    /// The agent's voice on the phone's own output, while an agent talks.
    person: Option<PersonOutput>,
}

struct PersonOutput {
    sink: Arc<PersonCallOutput>,
    /// The call it plays in.
    handle: BridgeHandle,
    /// Its two routes as they were.
    saved: MixerValues,
}

/// How often the microphone is given back to the person after a refused change.
const MICROPHONE_ATTEMPTS: usize = 3;

/// What a refused route change had already applied when it stopped.
struct RouteAttempt {
    muted: bool,
    speaker: bool,
    /// The call's output was changed; only then is there one to put back.
    output_touched: bool,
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
    /// The call's own outputs; `null` when only the sound server's card profile can move the call between them.
    pub voice_outputs: Option<DspVoiceOutputs>,
    /// Where the person hears the agent; `null` when the device cannot play it beside the call.
    pub person_output: Option<DspPersonOutput>,
}

/// The switches that send the call itself to the earpiece or the loudspeaker. The chip moves the call between them while
/// the sound server keeps its streams: a stream it closes during a call can hold the chip for 5 s (row 2238).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DspVoiceOutputs {
    pub earpiece: String,
    pub speaker: String,
    /// Set to 0 before the loudspeaker comes on.
    pub speaker_levels: Vec<String>,
    pub speaker_amp: String,
}

impl DspVoiceOutputs {
    fn controls(&self) -> impl Iterator<Item = &String> {
        [&self.speaker, &self.speaker_amp, &self.earpiece]
            .into_iter()
            .chain(&self.speaker_levels)
    }
}

/// The switches that send the sound server's call sound to each of the phone's outputs. q6routing gives a front end one
/// output at a time.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DspPersonOutput {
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
            voice_outputs: Some(DspVoiceOutputs {
                earpiece: VOICE_EARPIECE.into(),
                speaker: VOICE_SPEAKER.into(),
                speaker_levels: VOICE_SPEAKER_LEVELS.map(String::from).into(),
                speaker_amp: VOICE_SPEAKER_AMP.into(),
            }),
            person_output: Some(DspPersonOutput {
                earpiece: PERSON_EARPIECE.into(),
                speaker: PERSON_SPEAKER.into(),
            }),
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
    pub(super) voice_socket: Option<std::path::PathBuf>,
    pub(super) players: AlsaCallBridge,
    active: Mutex<Option<ActiveCallAudio>>,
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
        Self {
            mixer: AlsaMixer::new(amixer, profile.card.clone()),
            call_audio: CallAudioDaemon::new(busctl),
            speaker_profile: SpeakerProfileSwitcher::new(pactl),
            voice_socket: profile.voice_stream_socket.clone(),
            profile,
            players: AlsaCallBridge::new(),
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

    /// Lets the agent's voice out at the ear or on the loudspeaker. A refusal leaves the person without it and the
    /// call as it is.
    fn route_person_output(&self, current: &ActiveCallAudio, speaker: bool) {
        let (Some(person), Some(names)) = (&current.person, &self.profile.person_output) else {
            return;
        };
        let (on, off) = if speaker {
            (&names.speaker, &names.earpiece)
        } else {
            (&names.earpiece, &names.speaker)
        };
        let wanted = MixerValues::from([(off.clone(), OFF.into()), (on.clone(), ON.into())]);
        let routed = self.speaker_profile.call_sink().and_then(|sink| {
            self.route_call_sound(Some(&sink), &wanted)?;
            self.players
                .streams_into_sink(&person.handle, sink, self.speaker_profile.pactl())
        });
        match routed {
            Ok(streams) => person.sink.resume(streams),
            Err(error) => crate::logging::warn_with_fields(
                "calls.audio",
                "the person does not hear the agent on the phone",
                serde_json::json!({ "modem_call_id": current.call_id, "error": error.to_string() }),
            ),
        }
    }

    fn call_sound_goes_to(&self, wanted: &MixerValues) -> Result<bool, DaemonError> {
        let now = self.mixer.read()?;
        Ok(wanted
            .iter()
            .all(|(control, value)| now.get(control) == Some(value)))
    }

    /// Sends the sound server's call sound to the outputs `wanted` names. A front end changes its output only while
    /// nothing has it open; without a `sink` nothing has.
    fn route_call_sound(
        &self,
        sink: Option<&str>,
        wanted: &MixerValues,
    ) -> Result<(), DaemonError> {
        if self.call_sound_goes_to(wanted)? {
            return Ok(());
        }
        let change = || {
            // Off first: the front end goes to one output at a time.
            for value in [OFF, ON] {
                for (control, _) in wanted.iter().filter(|(_, wanted)| *wanted == value) {
                    self.mixer.set(control, value)?;
                }
            }
            Ok(())
        };
        match sink {
            Some(sink) => self.speaker_profile.with_sink_closed(sink, change),
            None => change(),
        }
    }

    /// Ends the agent's voice on the phone's own output and gives the call sound its outputs back.
    fn close_person_output(&self, current: &mut ActiveCallAudio) {
        let Some(person) = current.person.take() else {
            return;
        };
        person.sink.end();
        if matches!(self.call_sound_goes_to(&person.saved), Ok(true)) {
            return;
        }
        let sink = self.speaker_profile.call_sink().ok();
        if let Err(error) = self.route_call_sound(sink.as_deref(), &person.saved) {
            crate::logging::warn_with_fields(
                "calls.audio",
                "the phone's own output of the agent was not put back",
                serde_json::json!({ "modem_call_id": current.call_id, "error": error.to_string() }),
            );
        }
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

    /// The call's own output switches as they are now; `None` when this card has not all of them.
    fn voice_output_switches(&self) -> Option<MixerValues> {
        let names = self.profile.voice_outputs.as_ref()?;
        let now = self.mixer.read().ok()?;
        names
            .controls()
            .map(|control| Some((control.clone(), now.get(control)?.clone())))
            .collect()
    }

    /// Sends the call to the loudspeaker or the earpiece, with the microphone cut, and marks `touched` once anything of
    /// it changed; it sounds there once the voice stream is opened again. The chip does it while the sound server keeps
    /// its streams. A card without the switches moves with the sound server's card profile.
    fn place_call(
        &self,
        current: &mut ActiveCallAudio,
        speaker: bool,
        touched: &mut bool,
    ) -> Result<(), DaemonError> {
        if current.voice_outputs.is_none() {
            current.voice_outputs = self.voice_output_switches();
        }
        match (&self.profile.voice_outputs, &current.voice_outputs) {
            (Some(names), Some(before)) => {
                *touched = true;
                self.set_voice_output(names, before, speaker)
            }
            _ => {
                // The daemon can reselect Earpiece while updating its volume route.
                // Let it finish first, then make the UCM profile the final writer.
                if let Err(error) = self.call_audio.enable_speaker(speaker) {
                    crate::logging::info_with_fields(
                        "calls.audio",
                        "callaudiod refused EnableSpeaker, selecting the card profile directly",
                        serde_json::json!({
                            "modem_call_id": current.call_id,
                            "speaker": speaker,
                            "error": error.to_string(),
                        }),
                    );
                }
                let route = self.speaker_profile.set_speaker(speaker)?;
                *touched = true;
                // UCM can reopen the codec when replacing the endpoints.
                self.mixer
                    .set(self.profile.mic_mux.as_str(), self.profile.mic_cut.as_str())?;
                self.speaker_profile.verify_speaker(&route, speaker)
            }
        }
    }

    fn set_voice_output(
        &self,
        names: &DspVoiceOutputs,
        before: &MixerValues,
        speaker: bool,
    ) -> Result<(), DaemonError> {
        let unconfirmed = || {
            super::refuse(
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
            )
        };
        let set = |wanted: &[(&String, &str)]| {
            // Every switch is tried, also after one failed: a way back that stops half-way helps nobody.
            let mut tried = Ok(());
            for (control, value) in wanted {
                let done = self.mixer.set(control, value);
                tried = tried.and(done);
            }
            tried
        };
        let holds = |wanted: &[(&String, &str)]| {
            let now = self.mixer.read()?;
            let whole = wanted
                .iter()
                .all(|(control, value)| now.get(*control).map(String::as_str) == Some(*value));
            whole.then_some(()).ok_or_else(unconfirmed)
        };
        if speaker {
            // At its quietest, and read back, before anything sounds: between calls the amplifier stands at the level
            // of media, far above any call. The phone's volume program raises it once the call is there.
            let quiet: Vec<_> = names
                .speaker_levels
                .iter()
                .map(|level| (level, "0"))
                .collect();
            set(&quiet)?;
            holds(&quiet)?;
            set(&[(&names.speaker, ON), (&names.speaker_amp, ON)])?;
            holds(&[
                (&names.speaker, ON),
                (&names.earpiece, OFF),
                (&names.speaker_amp, ON),
            ])
        } else {
            // Silent before its level goes back up.
            let amp = before[&names.speaker_amp].as_str();
            let set_moved = set(&[(&names.earpiece, ON), (&names.speaker_amp, amp)]);
            holds(&[
                (&names.earpiece, ON),
                (&names.speaker, OFF),
                (&names.speaker_amp, amp),
            ])?;
            let levels: Vec<_> = names
                .speaker_levels
                .iter()
                .map(|level| (level, before[level].as_str()))
                .collect();
            set_moved.and(set(&levels))
        }
    }

    // VoiceMMode1 reads the mixer ports when its second PCM opens. A new
    // PipeWire profile alone leaves the active DSP on the old ports.
    fn reopen_voice(&self) -> Result<(), DaemonError> {
        let Some(socket) = &self.voice_socket else {
            return Ok(());
        };
        match super::voice_stream::reopen(socket, super::voice_stream::REOPEN_LIMIT) {
            Ok(true) => Ok(()),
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
    /// route that works (never the loudspeaker on a failed return to the earpiece), give the
    /// microphone back to a person who was talking, and record the route the phone is really in
    /// so every client sees it. What could not be put back is said.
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
        if attempt.output_touched {
            let target = attempt.speaker && previous.speaker;
            let placed = self.place_call(current, target, &mut false).is_ok();
            path_ok = placed && self.reopen_voice().is_ok();
            // Report the output the card really holds; an unconfirmed one stays shown as the
            // loudspeaker so the person can turn it off again.
            speaker_now = if placed {
                target
            } else {
                attempt.speaker || previous.speaker
            };
        }
        let kernel_voice = current.audio_use == CallAudioUse::KernelVoice;
        if kernel_voice {
            let _ = self
                .mixer
                .set(PLAYBACK_MIXER, if previous.muted { OFF } else { ON });
        }
        // A refused loudspeaker never costs the person their voice (row 2238).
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
        if !kernel_voice && daemon_muted != muted_now && self.call_audio.mute_mic(muted_now).is_ok()
        {
            daemon_muted = muted_now;
        }
        current.route = CallAudioRoute {
            muted: muted_now,
            speaker: speaker_now,
        };
        current.daemon_muted = daemon_muted;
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
        plan(&self.profile, &self.mixer.read()?)?;
        let pre_call_source_muted = self.speaker_profile.default_source_muted().ok();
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
            && (pre_call_source_muted == Some(true)
                || self.speaker_profile.default_source_muted().ok() == Some(true))
        {
            crate::logging::warn_with_fields(
                "calls.audio",
                "default audio source is muted when call started",
                serde_json::json!({ "modem_call_id": call_id }),
            );
        }
        *active = Some(ActiveCallAudio {
            call_id: call_id.to_string(),
            saved,
            displaced,
            audio_use,
            route: CallAudioRoute::default(),
            daemon_muted: false,
            pre_call_source_muted,
            voice_outputs: None,
            person: None,
        });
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
        self.close_person_output(&mut current);
        if let (Some(names), Some(before), true) = (
            &self.profile.voice_outputs,
            &current.voice_outputs,
            current.route.speaker,
        ) {
            if let Err(error) = self.set_voice_output(names, before, false) {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the loudspeaker's switches were not put back after the call",
                    serde_json::json!({ "modem_call_id": call_id, "error": error.to_string() }),
                );
            }
        }
        let speaker = if current.route.speaker && current.voice_outputs.is_none() {
            self.call_audio.enable_speaker(false)
        } else {
            Ok(())
        };
        let mic = if current.daemon_muted {
            self.call_audio.mute_mic(false)
        } else {
            Ok(())
        };
        let restored = self.give_back(&current.saved, &current.displaced);
        let _ = self.ask_call_audio(call_id, CallAudioMode::Default);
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
                "callaudiod refused the end-of-call reset",
                serde_json::json!({ "modem_call_id": call_id, "mic_refused": mic.is_err(), "speaker_refused": speaker.is_err() }),
            );
        }
        restored
    }

    fn audio_route(&self, call_id: &str) -> Option<CallAudioRoute> {
        self.lock()
            .as_ref()
            .filter(|current| current.call_id == call_id)
            .map(|current| current.route)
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
        self.close_person_output(current);
        // Reconcile callaudiod's mic mute state when returning to a person call: a call muted on
        // the phone (daemon_muted = true) and later unmuted while in KernelVoice must unmute
        // callaudiod before reopening the handset mic, and a call muted remotely must sync mute.
        if !current.route.muted && current.daemon_muted {
            self.call_audio.mute_mic(false)?;
            current.daemon_muted = false;
        } else if current.route.muted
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
        let names = self.profile.person_output.as_ref()?;
        let mut active = self.lock();
        let current = active
            .as_mut()
            // The person may have taken the call over while the agent's voice was opening.
            .filter(|current| {
                current.call_id == handle.call_id && current.audio_use == CallAudioUse::KernelVoice
            })?;
        self.close_person_output(current);
        let opened = self.mixer.read().and_then(|now| {
            let mut saved = MixerValues::new();
            for control in [&names.earpiece, &names.speaker] {
                let value = now.get(control).ok_or_else(|| {
                    super::refuse(
                        "calls_audio_path_missing",
                        format!("This phone's sound driver has no `{control}`."),
                        false,
                    )
                })?;
                saved.insert(control.clone(), value.clone());
            }
            Ok(saved)
        });
        let saved = match opened {
            Ok(saved) => saved,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the person does not hear the agent on the phone",
                    serde_json::json!({ "modem_call_id": current.call_id, "error": error.to_string() }),
                );
                return None;
            }
        };
        let sink = Arc::new(PersonCallOutput::new(&current.call_id));
        current.person = Some(PersonOutput {
            sink: Arc::clone(&sink),
            handle: handle.clone(),
            saved,
        });
        self.route_person_output(current, current.route.speaker);
        Some(sink)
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
        let mut output_touched = false;
        // The card's outputs change under it: the agent's voice on the phone pauses and comes back on the new one.
        if let Some(person) = current.person.as_ref().filter(|_| switching) {
            person.sink.hold();
        }
        let result = (|| {
            // Cut the uplink before waiting on the shell. While the voice path moves it stays cut:
            // the microphone opens again only after the new path is confirmed (and never while the
            // kernel voice or a remote client holds the uplink).
            if (kernel_voice || muted || switching) && !previous.muted {
                self.mixer
                    .set(self.profile.mic_mux.as_str(), self.profile.mic_cut.as_str())?;
            }
            if !kernel_voice && muted && !previous.muted && !daemon_muted {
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
                self.place_call(current, speaker, &mut output_touched)?;
                self.reopen_voice()?;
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
                // A live microphone whose call the kernel moved itself does not wait for the sound server.
                let live = switching && !previous.muted && current.voice_outputs.is_some();
                if !muted && !live && self.speaker_profile.default_source_muted().ok() == Some(true)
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
            let settled = self.settle_failed_route(
                current,
                previous,
                RouteAttempt {
                    muted,
                    speaker,
                    output_touched,
                    daemon_muted,
                },
                error,
            );
            if switching {
                self.route_person_output(current, current.route.speaker);
            }
            return Err(settled);
        }
        current.route = CallAudioRoute { muted, speaker };
        current.daemon_muted = daemon_muted;
        if switching {
            self.route_person_output(current, speaker);
        }
        Ok(())
    }
}
